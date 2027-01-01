// Linux distributions can ship the stable HarfBuzz runtime without the
// unversioned linker symlink or development headers. Use only this subset
// of libharfbuzz.so.0's hb.h and hb-ft.h ABI on such systems.
typedef struct hb_font_t hb_font_t;
typedef struct hb_buffer_t hb_buffer_t;
typedef struct hb_feature_t hb_feature_t;
typedef struct {
    uint32_t codepoint, mask, cluster, var1, var2;
} hb_glyph_info_t;
typedef struct {
    int32_t x_advance, y_advance, x_offset, y_offset;
    uint32_t var;
} hb_glyph_position_t;
hb_font_t *hb_ft_font_create_referenced(FT_Face face);
void hb_ft_font_set_load_flags(hb_font_t *font, int flags);
void hb_font_destroy(hb_font_t *font);
hb_buffer_t *hb_buffer_create(void);
void hb_buffer_destroy(hb_buffer_t *buffer);
void hb_buffer_add_utf8(hb_buffer_t *, const char *, int, unsigned, int);
void hb_buffer_guess_segment_properties(hb_buffer_t *);
void hb_shape(hb_font_t *, hb_buffer_t *, const hb_feature_t *, unsigned);
hb_glyph_info_t *hb_buffer_get_glyph_infos(hb_buffer_t *, unsigned *);
hb_glyph_position_t *hb_buffer_get_glyph_positions(hb_buffer_t *, unsigned *);
