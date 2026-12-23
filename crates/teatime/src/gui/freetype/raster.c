// Keep FreeType's platform-dependent structures and all borrowed glyph data
// inside this call. The caller owns the font, output metrics and RGBA tiles.
#include <ft2build.h>
#include FT_FREETYPE_H
#include FT_LCD_FILTER_H
#include <stdint.h>
#include <limits.h>

struct glyph {
    int32_t left, top, width, height;
};

int teatime_raster(const uint8_t *font, size_t length, uint32_t index,
                   int size, int lcd, int tile, int stride, int *advance,
                   int *ascent, int *descent, struct glyph *glyphs,
                   uint8_t *pixels, size_t capacity) {
    FT_Library library = NULL;
    FT_Face face = NULL;
    if (length > LONG_MAX || index > INT32_MAX || size < 1 || size > 128 * 64 ||
        tile < 1 || tile > 192 || stride != tile * 10 ||
        capacity != (size_t)stride * stride * 4)
        return -1;

    int err = FT_Init_FreeType(&library);
    if (err) return err;
#define CHECK(call) do { err = (call); if (err) goto done; } while (0)
    CHECK(FT_New_Memory_Face(library, font, (FT_Long)length, index, &face));
    CHECK(FT_Select_Charmap(face, FT_ENCODING_UNICODE));
    CHECK(FT_Set_Char_Size(face, 0, size, 72, 72));
    if (lcd) CHECK(FT_Library_SetLcdFilter(library, FT_LCD_FILTER_DEFAULT));

    *ascent = face->size->metrics.ascender / 64;
    *descent = -face->size->metrics.descender / 64;
    const int flags = FT_LOAD_NO_BITMAP | FT_LOAD_TARGET_LIGHT;
    CHECK(FT_Load_Char(face, 'M', flags));
    *advance = face->glyph->advance.x / 64;
    for (int c = 33; c <= 126; ++c) {
        FT_UInt id = FT_Get_Char_Index(face, c);
        if (!id) continue;
        CHECK(FT_Load_Glyph(face, id, flags));
        FT_GlyphSlot slot = face->glyph;
        if (slot->metrics.width > tile * 64 || slot->metrics.height > tile * 64)
            continue;
        CHECK(FT_Render_Glyph(slot, lcd ? FT_RENDER_MODE_LCD : FT_RENDER_MODE_NORMAL));
        const FT_Bitmap *b = &slot->bitmap;
        const unsigned channels = lcd ? 3 : 1;
        if (!b->buffer || b->pixel_mode != (lcd ? FT_PIXEL_MODE_LCD : FT_PIXEL_MODE_GRAY) ||
            b->width % channels || b->width / channels > (unsigned)tile ||
            b->rows > (unsigned)tile || b->pitch < (int)b->width)
            continue;
        const int i = c - 33;
        glyphs[i] = (struct glyph){slot->bitmap_left, slot->bitmap_top,
                                   b->width / channels, b->rows};
        for (unsigned y = 0; y < b->rows; ++y) {
            const uint8_t *src = b->buffer + y * (size_t)b->pitch;
            uint8_t *dst = pixels + 4 * (((i / 10 * tile + y) * stride) + i % 10 * tile);
            for (unsigned x = 0; x < b->width; x += channels) {
                *dst++ = src[x];
                *dst++ = src[x + (lcd ? 1 : 0)];
                *dst++ = src[x + (lcd ? 2 : 0)];
                *dst++ = 255;
            }
        }
    }
done:
    if (face) FT_Done_Face(face);
    FT_Done_FreeType(library);
    return err;
}
