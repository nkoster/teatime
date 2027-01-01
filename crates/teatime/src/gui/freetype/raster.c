// All face, buffer and bitmap pointers are local to one raster request.
// The caller owns the font, UTF-8 bytes, metrics and RGBA tiles.
#include <ft2build.h>
#include FT_FREETYPE_H
#include FT_LCD_FILTER_H
#include FT_SYNTHESIS_H
#include <fontconfig/fontconfig.h>
#include <stdint.h>
#include <limits.h>
#ifdef HAVE_HB_HEADERS
#include <hb.h>
#include <hb-ft.h>
#else
#include "hb_abi.h"
#endif

void teatime_preferences(int *hint, int *order) {
    FcPattern *pattern = FcNameParse((const FcChar8 *)"monospace");
    if (!pattern) return;
    if (FcConfigSubstitute(NULL, pattern, FcMatchPattern)) {
        FcDefaultSubstitute(pattern);
        FcResult result;
        FcPattern *match = FcFontMatch(NULL, pattern, &result);
        if (match) {
            FcBool enabled;
            FcPatternGetInteger(match, FC_HINT_STYLE, 0, hint);
            if (FcPatternGetBool(match, FC_HINTING, 0, &enabled) == FcResultMatch && !enabled)
                *hint = FC_HINT_NONE;
            FcPatternGetInteger(match, FC_RGBA, 0, order);
            if (FcPatternGetBool(match, FC_ANTIALIAS, 0, &enabled) == FcResultMatch && !enabled)
                *order = FC_RGBA_NONE;
            FcPatternDestroy(match);
        }
    }
    FcPatternDestroy(pattern);
}

struct glyph {
    int32_t left, top, width, height;
};

struct request {
    int32_t size, hint, mask, tile, stride, bold, italic;
};

struct metrics {
    int32_t advance, ascent, descent, count;
};

static int load_flags(int hint, int lcd) {
    switch (hint) {
    case FC_HINT_NONE: return FT_LOAD_NO_HINTING;
    case FC_HINT_SLIGHT: return FT_LOAD_TARGET_LIGHT;
    case FC_HINT_FULL: return lcd ? FT_LOAD_TARGET_LCD : FT_LOAD_TARGET_NORMAL;
    default: return FT_LOAD_TARGET_NORMAL;
    }
}

static int render(FT_Face face, FT_UInt id, int flags, const struct request *r,
                  int x_offset, int y_offset, struct glyph *glyph, uint8_t *pixels) {
    if (!id || FT_Load_Glyph(face, id, flags)) return 0;
    FT_GlyphSlot slot = face->glyph;
    if (r->bold) FT_GlyphSlot_Embolden(slot);
    if (r->italic) FT_GlyphSlot_Oblique(slot);
    if (slot->metrics.width > r->tile * 64 || slot->metrics.height > r->tile * 64)
        return 0;
    const int lcd = r->mask != 0;
    if (FT_Render_Glyph(slot, lcd ? FT_RENDER_MODE_LCD : FT_RENDER_MODE_NORMAL))
        return 0;
    const FT_Bitmap *b = &slot->bitmap;
    const unsigned channels = lcd ? 3 : 1;
    if (!b->width || !b->rows) return 1;
    if (!b->buffer || b->pixel_mode != (lcd ? FT_PIXEL_MODE_LCD : FT_PIXEL_MODE_GRAY) ||
        b->width % channels || b->width / channels > (unsigned)r->tile ||
        b->rows > (unsigned)r->tile || b->pitch < (int)b->width ||
        slot->bitmap_left < -r->tile || slot->bitmap_left > r->tile ||
        slot->bitmap_top < -r->tile || slot->bitmap_top > r->tile)
        return 0;
    *glyph = (struct glyph){slot->bitmap_left + x_offset, slot->bitmap_top + y_offset,
                           b->width / channels, b->rows};
    for (unsigned y = 0; y < b->rows; ++y) {
        const uint8_t *src = b->buffer + y * (size_t)b->pitch;
        uint8_t *dst = pixels + 4 * (y * r->stride);
        for (unsigned x = 0; x < b->width; x += channels) {
            *dst++ = src[x + (r->mask == 2 ? 2 : 0)];
            *dst++ = src[x + (lcd ? 1 : 0)];
            *dst++ = src[x + (r->mask == 1 ? 2 : 0)];
            *dst++ = 255;
        }
    }
    return 1;
}

static int round_pixel(int64_t v) {
    return (int)((v + (v < 0 ? -32 : 32)) / 64);
}

int teatime_raster(const uint8_t *font, size_t length, uint32_t index,
                   const struct request *r, const char *text, size_t bytes,
                   struct metrics *metrics, struct glyph *glyphs, size_t slots,
                   uint8_t *pixels, size_t capacity) {
    FT_Library library = NULL;
    FT_Face face = NULL;
    hb_font_t *hb = NULL;
    hb_buffer_t *buffer = NULL;
    const int tile = r->tile, stride = r->stride;
    if (length > LONG_MAX || index > INT32_MAX || r->size < 1 || r->size > 128 * 64 ||
        tile < 1 || tile > 192 || bytes > 64 || stride < tile || stride % tile ||
        stride > 2048 || slots < (bytes ? 16u : 94u) ||
        capacity != (size_t)stride * stride * 4)
        return -1;
    const int columns = stride / tile;
    if (columns * columns < (bytes ? 16 : 94)) return -1;

    int err = FT_Init_FreeType(&library);
    if (err) return err;
#define CHECK(call) do { err = (call); if (err) goto done; } while (0)
    CHECK(FT_New_Memory_Face(library, font, (FT_Long)length, index, &face));
    CHECK(FT_Select_Charmap(face, FT_ENCODING_UNICODE));
    CHECK(FT_Set_Char_Size(face, 0, r->size, 72, 72));
    if (r->mask) CHECK(FT_Library_SetLcdFilter(library, FT_LCD_FILTER_DEFAULT));

    const int flags = FT_LOAD_NO_BITMAP | load_flags(r->hint, r->mask);
    hb_glyph_info_t *infos = NULL;
    hb_glyph_position_t *positions = NULL;
    if (!bytes) {
        metrics->ascent = face->size->metrics.ascender / 64;
        metrics->descent = -face->size->metrics.descender / 64;
        // A mask switch must never change the terminal dimensions.
        CHECK(FT_Load_Char(face, 'M', FT_LOAD_NO_BITMAP | load_flags(r->hint, 0)));
        metrics->advance = round_pixel(face->glyph->advance.x);
        metrics->count = 94;
    } else {
        hb = hb_ft_font_create_referenced(face);
        buffer = hb_buffer_create();
        if (!hb || !buffer) { err = -1; goto done; }
        hb_ft_font_set_load_flags(hb, flags);
        hb_buffer_add_utf8(buffer, text, (int)bytes, 0, (int)bytes);
        hb_buffer_guess_segment_properties(buffer);
        hb_shape(hb, buffer, NULL, 0);
        unsigned count = 0, n = 0;
        infos = hb_buffer_get_glyph_infos(buffer, &count);
        positions = hb_buffer_get_glyph_positions(buffer, &n);
        if (!infos || !positions || !count || count > 16 || count != n) {
            err = -1;
            goto done;
        }
        metrics->count = count;
    }

    // Advances affect only subsequent glyphs inside this cluster. No pen
    // position or direction survives the call. At most 16 signed 32-bit
    // offsets/advances are accumulated in 64 bits before rounding.
    int64_t x = 0, y = 0;
    for (int i = 0; i < metrics->count; ++i) {
        FT_UInt id = infos ? infos[i].codepoint : FT_Get_Char_Index(face, i + 33);
        int dx = 0, dy = 0;
        if (positions) {
            dx = round_pixel(x + positions[i].x_offset);
            dy = round_pixel(y + positions[i].y_offset);
            if (dx < -2 * tile || dx > 2 * tile || dy < -2 * tile || dy > 2 * tile) {
                err = -1;
                goto done;
            }
            x += positions[i].x_advance;
            y += positions[i].y_advance;
        }
        uint8_t *dst = pixels + 4 * ((i / columns * tile * stride) + i % columns * tile);
        if (!render(face, id, flags, r, dx, dy, &glyphs[i], dst) && bytes) {
            err = -1; // Never publish a partial cluster.
            goto done;
        }
    }
done:
    if (buffer) hb_buffer_destroy(buffer);
    if (hb) hb_font_destroy(hb);
    if (face) FT_Done_Face(face);
    FT_Done_FreeType(library);
    return err;
}
