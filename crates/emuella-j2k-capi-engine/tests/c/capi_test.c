/* SPDX-License-Identifier: Apache-2.0 */
/*
 * The C API from C: encode, probe, open, inspect, decode, interleave, MJ2 and
 * JPX, and failures. Built and run by tests/c_program.rs; exits 0 on success.
 * Written in C89 so that it builds with any C compiler.
 */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "emuella_j2k.h"

static int failures = 0;

#define CHECK(cond)                                                          \
    do {                                                                     \
        if (!(cond)) {                                                       \
            fprintf(stderr, "%s:%d: check failed: %s (last error: %s)\n",    \
                    __FILE__, __LINE__, #cond, ej2k_last_error());           \
            failures++;                                                      \
        }                                                                    \
    } while (0)

#define OK(call) CHECK((call) == EJ2K_OK)

#define W 23
#define H 17
#define N 3

static int32_t samples[N][W * H];

static void fill(int frame)
{
    int c, i;
    for (c = 0; c < N; c++)
        for (i = 0; i < W * H; i++)
            samples[c][i] = (int32_t)((i * 7 + c * 40 + frame * 13) % 256);
}

/* Encode the samples with the given options' format, HT and layers. */
static ej2k_buffer *encode(uint32_t format, uint32_t ht, int lossy)
{
    ej2k_component comps[N];
    ej2k_encode_options o;
    ej2k_buffer *out = NULL;
    double rates[2];
    int c;

    OK(ej2k_encode_options_init(&o, sizeof o));
    CHECK(o.struct_size == sizeof o);
    CHECK(o.levels == 5 && o.reversible == 1 && o.mct == 1);
    CHECK(o.code_block_width_exp == 6 && o.guard_bits == 2);
    o.width = W;
    o.height = H;
    o.format = format;
    o.ht = ht;
    o.comment = "written by the C test";
    if (lossy) {
        rates[0] = 1.0;
        rates[1] = HUGE_VAL;
        o.reversible = 0;
        o.layer_rates = rates;
        o.num_layer_rates = 2;
    }
    for (c = 0; c < N; c++) {
        comps[c].samples = samples[c];
        comps[c].stride = 0;
        comps[c].precision = 8;
        comps[c].is_signed = 0;
        comps[c].dx = 1;
        comps[c].dy = 1;
    }
    OK(ej2k_encode(comps, N, &o, &out));
    return out;
}

static void bytes_of(const ej2k_buffer *b, const uint8_t **data, size_t *size)
{
    OK(ej2k_buffer_get(b, data, size));
}

/* Whether the image's planes are the samples, exactly. */
static int same(const ej2k_image *image)
{
    uint32_t count = 0, i;
    ej2k_plane p;
    OK(ej2k_image_plane_count(image, &count));
    if (count != N)
        return 0;
    for (i = 0; i < count; i++) {
        p.struct_size = sizeof p;
        OK(ej2k_image_plane(image, i, &p));
        CHECK(p.struct_size == sizeof p);
        if (p.width != W || p.height != H || p.precision != 8 || p.is_signed)
            return 0;
        if (memcmp(p.data, samples[i], sizeof samples[i]) != 0)
            return 0;
    }
    return 1;
}

static void round_trips(void)
{
    uint32_t format, ht;
    for (format = 0; format < 2; format++) {
        for (ht = 0; ht < 2; ht++) {
            ej2k_buffer *file = encode(format, ht, 0);
            const uint8_t *data;
            size_t size;
            ej2k_image *image = NULL;
            ej2k_file_info info;
            bytes_of(file, &data, &size);
            info.struct_size = sizeof info;
            OK(ej2k_probe(data, size, &info));
            CHECK(info.kind == (format ? EJ2K_KIND_JP2 : EJ2K_KIND_CODESTREAM));
            CHECK(info.count == 1);
            OK(ej2k_decode_memory(data, size, 0, NULL, &image));
            CHECK(same(image));
            ej2k_image_free(image);
            ej2k_buffer_free(file);
        }
    }
}

static void inspect_and_options(void)
{
    ej2k_buffer *file = encode(EJ2K_FORMAT_JP2, 0, 1);
    const uint8_t *data;
    size_t size;
    ej2k_codestream *cs = NULL;
    ej2k_image_info info;
    ej2k_component_info comp;
    ej2k_decode_options d;
    ej2k_image *image = NULL;
    ej2k_plane p;
    uint32_t pick[1];
    uint8_t rgb[W * H * N];
    uint16_t wide[W * H * N];

    bytes_of(file, &data, &size);
    OK(ej2k_open(data, size, 0, 0, &cs));
    info.struct_size = sizeof info;
    OK(ej2k_codestream_info(cs, &info));
    CHECK(info.x1 - info.x0 == W && info.y1 - info.y0 == H);
    CHECK(info.num_components == N && info.tiles_across == 1);
    CHECK(info.has_jp2_header && info.has_color_space && info.color_space == 16);
    comp.struct_size = sizeof comp;
    OK(ej2k_codestream_component(cs, 1, &comp));
    CHECK(comp.precision == 8 && comp.width == W && comp.height == H);
    CHECK(ej2k_codestream_component(cs, N, &comp) == EJ2K_ERR_REQUEST);

    /* One layer, one component, an area, at a reduction. */
    OK(ej2k_decode_options_init(&d, sizeof d));
    CHECK(d.apply_jp2 == 1 && d.layers == 0 && d.components == NULL);
    pick[0] = 2;
    d.layers = 1;
    d.components = pick;
    d.num_components = 1;
    d.use_area = 1;
    d.area_x0 = 4;
    d.area_y0 = 2;
    d.area_x1 = 20;
    d.area_y1 = 10;
    d.reduce = 1;
    d.threads = 2;
    OK(ej2k_decode(cs, &d, &image));
    p.struct_size = sizeof p;
    OK(ej2k_image_plane(image, 0, &p));
    CHECK(p.component == 2 && p.x0 == 2 && p.y0 == 1 && p.width == 8 && p.height == 4);
    CHECK(ej2k_image_plane(image, 1, &p) == EJ2K_ERR_REQUEST);
    ej2k_image_free(image);

    /* Everything, interleaved. */
    OK(ej2k_decode(cs, NULL, &image));
    OK(ej2k_image_interleave(image, 1, 0, rgb, sizeof rgb, 0));
    OK(ej2k_image_interleave(image, 2, EJ2K_INTERLEAVE_CLAMP, wide, sizeof wide, 0));
    CHECK(rgb[5 * N + 1] == wide[5 * N + 1]);
    CHECK(ej2k_image_interleave(image, 1, 0, rgb, sizeof rgb - 1, 0) == EJ2K_ERR_ARGUMENT);
    CHECK(ej2k_image_interleave(image, 3, 0, rgb, sizeof rgb, 0) == EJ2K_ERR_ARGUMENT);
    ej2k_image_free(image);
    ej2k_codestream_free(cs);
    ej2k_buffer_free(file);
}

static void movies_and_jpx(void)
{
    ej2k_buffer *frames[3];
    const uint8_t *ptrs[3];
    size_t sizes[3];
    ej2k_buffer *movie = NULL, *jpx = NULL;
    const uint8_t *data;
    size_t size;
    ej2k_file_info info;
    ej2k_frame_info frame;
    ej2k_image *image = NULL;
    uint32_t spaces[1];
    ej2k_jpx_options jo;
    ej2k_jpx_layer layers[2];
    ej2k_jpx_registration regs[2];
    ej2k_jpx_instruction inst[2];
    ej2k_jpx_set set;
    int f;

    for (f = 0; f < 3; f++) {
        fill(f);
        frames[f] = encode(EJ2K_FORMAT_CODESTREAM, (uint32_t)(f & 1), 0);
        bytes_of(frames[f], &ptrs[f], &sizes[f]);
    }
    OK(ej2k_write_mj2(ptrs, sizes, 3, 25, 1, &movie));
    bytes_of(movie, &data, &size);
    info.struct_size = sizeof info;
    OK(ej2k_probe(data, size, &info));
    CHECK(info.kind == EJ2K_KIND_MJ2 && info.count == 3);
    CHECK(info.mj2_width == W && info.mj2_height == H && info.mj2_timescale == 25);
    frame.struct_size = sizeof frame;
    OK(ej2k_mj2_frame_info(data, size, 1, &frame));
    CHECK(frame.time == 1 && frame.duration == 1 && !frame.has_second_field);
    OK(ej2k_decode_memory(data, size, 2, NULL, &image));
    CHECK(same(image)); /* the samples hold frame 2 */
    ej2k_image_free(image);
    CHECK(ej2k_decode_memory(data, size, 3, NULL, &image) == EJ2K_ERR_REQUEST);

    spaces[0] = 16;
    OK(ej2k_write_jpx(ptrs, sizes, 3, spaces, 1, 64, &jpx));
    bytes_of(jpx, &data, &size);
    OK(ej2k_probe(data, size, &info));
    CHECK(info.kind == EJ2K_KIND_JPX && info.count == 3);
    CHECK(memcmp(info.brand, "jpx ", 4) == 0);
    OK(ej2k_decode_memory(data, size, 2, NULL, &image));
    CHECK(same(image));
    ej2k_image_free(image);
    ej2k_buffer_free(jpx);

    /* Two layers, each its codestream, placed by a composition. */
    OK(ej2k_jpx_options_init(&jo, sizeof jo));
    CHECK(jo.struct_size == sizeof jo);
    memset(layers, 0, sizeof layers);
    memset(regs, 0, sizeof regs);
    memset(inst, 0, sizeof inst);
    for (f = 0; f < 2; f++) {
        regs[f].codestream = (uint16_t)f;
        regs[f].xr = regs[f].yr = 1;
        layers[f].codestreams = &regs[f];
        layers[f].num_codestreams = 1;
        inst[f].fields = EJ2K_INSTRUCTION_OFFSET;
        inst[f].x = (uint32_t)f;
    }
    set.repeat = 0;
    set.tick = 0;
    set.instructions = inst;
    set.num_instructions = 2;
    jo.layers = layers;
    jo.num_layers = 2;
    jo.has_composition = 1;
    jo.width = W + 1;
    jo.height = H;
    jo.sets = &set;
    jo.num_sets = 1;
    OK(ej2k_write_jpx_with(ptrs, sizes, 2, &jo, &jpx));
    bytes_of(jpx, &data, &size);
    OK(ej2k_probe(data, size, &info));
    CHECK(info.kind == EJ2K_KIND_JPX && info.count == 2);
    ej2k_buffer_free(jpx);
    jpx = NULL;
    /* Unknown instruction fields are refused. */
    inst[1].fields = 0x80;
    CHECK(ej2k_write_jpx_with(ptrs, sizes, 2, &jo, &jpx) == EJ2K_ERR_ARGUMENT);

    ej2k_buffer_free(movie);
    for (f = 0; f < 3; f++)
        ej2k_buffer_free(frames[f]);
}

static void failures_and_flags(void)
{
    static const uint8_t junk[8] = {1, 2, 3, 4, 5, 6, 7, 8};
    ej2k_image *image = NULL;
    ej2k_stop *stop = NULL;
    ej2k_decode_options d;
    ej2k_buffer *file;
    const uint8_t *data;
    size_t size;

    CHECK(ej2k_decode_memory(NULL, 8, 0, NULL, &image) == EJ2K_ERR_ARGUMENT);
    CHECK(strlen(ej2k_last_error()) > 0);
    CHECK(ej2k_decode_memory(junk, sizeof junk, 0, NULL, &image) == EJ2K_ERR_CORRUPT);
    CHECK(strcmp(ej2k_status_name(EJ2K_ERR_CORRUPT), "EJ2K_ERR_CORRUPT") == 0);
    CHECK(ej2k_decode_options_init(&d, 4) == EJ2K_ERR_ARGUMENT);

    fill(0);
    file = encode(EJ2K_FORMAT_CODESTREAM, 1, 0);
    bytes_of(file, &data, &size);
    CHECK(ej2k_decode_memory(data, size / 2, 0, NULL, &image) == EJ2K_ERR_TRUNCATED);
    OK(ej2k_stop_new(&stop));
    OK(ej2k_stop_raise(stop));
    OK(ej2k_decode_options_init(&d, sizeof d));
    d.stop = stop;
    CHECK(ej2k_decode_memory(data, size, 0, &d, &image) == EJ2K_ERR_STOPPED);
    OK(ej2k_stop_reset(stop));
    OK(ej2k_decode_memory(data, size, 0, &d, &image));
    CHECK(strlen(ej2k_last_error()) == 0);
    ej2k_image_free(image);
    d.max_samples = 10;
    CHECK(ej2k_decode_memory(data, size, 0, &d, &image) == EJ2K_ERR_LIMIT);
    ej2k_stop_free(stop);
    ej2k_buffer_free(file);

    ej2k_image_free(NULL);
    ej2k_buffer_free(NULL);
    ej2k_codestream_free(NULL);
    ej2k_stop_free(NULL);
}

/* The structures' sizes as the library has them, from the command line, in the order
 * below: the header's layout must be the library's. */
static void sizes(int argc, char **argv)
{
    size_t c[15];
    int i;
    c[0] = sizeof(ej2k_decode_options);
    c[1] = sizeof(ej2k_encode_options);
    c[2] = sizeof(ej2k_component);
    c[3] = sizeof(ej2k_plane);
    c[4] = sizeof(ej2k_image_info);
    c[5] = sizeof(ej2k_component_info);
    c[6] = sizeof(ej2k_file_info);
    c[7] = sizeof(ej2k_frame_info);
    c[8] = sizeof(ej2k_jpx_registration);
    c[9] = sizeof(ej2k_jpx_layer);
    c[10] = sizeof(ej2k_jpx_instruction);
    c[11] = sizeof(ej2k_jpx_set);
    c[12] = sizeof(ej2k_jpx_group);
    c[13] = sizeof(ej2k_jpx_extension);
    c[14] = sizeof(ej2k_jpx_options);
    CHECK(argc == 16);
    for (i = 0; i < 15 && i + 1 < argc; i++) {
        if (strtoul(argv[i + 1], NULL, 10) != (unsigned long)c[i]) {
            fprintf(stderr, "structure %d: %lu bytes in C, %s in the library\n", i,
                    (unsigned long)c[i], argv[i + 1]);
            failures++;
        }
    }
}

int main(int argc, char **argv)
{
    sizes(argc, argv);
    CHECK(ej2k_abi_version() == EMUELLA_J2K_ABI_VERSION);
    CHECK(strlen(ej2k_version()) >= 5);
    fill(0);
    round_trips();
    inspect_and_options();
    movies_and_jpx();
    failures_and_flags();
    if (failures) {
        fprintf(stderr, "%d checks failed\n", failures);
        return 1;
    }
    printf("emuella-j2k %s: C API test passed\n", ej2k_version());
    return 0;
}
