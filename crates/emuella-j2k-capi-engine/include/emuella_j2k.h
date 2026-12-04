/* SPDX-License-Identifier: Apache-2.0 */
/*
 * emuella_j2k.h - the C API of emuella-j2k, a JPEG 2000 and HTJ2K codec.
 *
 * Link against the emuella_j2k_capi_engine library (shared or static) built from the
 * emuella-j2k-capi-engine crate. The header is C89/C99 and C++ compatible.
 *
 * Conventions
 * - Every function that can fail returns an ej2k_status: EJ2K_OK (0) or an
 *   error code. ej2k_last_error() then describes the failure in words.
 * - Objects are opaque handles, created by the library and released by the
 *   matching *_free function (which accepts NULL).
 * - Structures that cross the boundary start with a uint32_t struct_size.
 *   Option structures are prepared by their *_init function, given
 *   sizeof(the structure), and then changed field by field. Output structures
 *   are filled up to the struct_size the caller sets (normally sizeof), and
 *   struct_size is then set to the bytes the library wrote. A later ABI
 *   version only appends fields, so a program built against this header keeps
 *   working with a later library.
 * - Booleans are uint32_t: zero is false, anything else true.
 * - The library never lets a Rust panic cross into C: one is reported as
 *   EJ2K_ERR_INTERNAL.
 * - Handles can be used from any thread. A codestream handle can be decoded
 *   from several threads at once; images and buffers are read-only.
 */
#ifndef EMUELLA_J2K_H
#define EMUELLA_J2K_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* The ABI this header describes; ej2k_abi_version() gives the library's. */
#define EMUELLA_J2K_ABI_VERSION 1

/* ---------------------------------------------------------------- status */

typedef int32_t ej2k_status;

#define EJ2K_OK 0
/* A null pointer, a struct_size too small, an option out of range. */
#define EJ2K_ERR_ARGUMENT 1
/* The data ends before what its markers or boxes say it holds. */
#define EJ2K_ERR_TRUNCATED 2
/* The data breaks the standard. */
#define EJ2K_ERR_CORRUPT 3
/* Something the standard allows that the codec does not handle. */
#define EJ2K_ERR_UNSUPPORTED 4
/* The work would pass a limit the caller set (max_samples) or memory. */
#define EJ2K_ERR_LIMIT 5
/* The request cannot be served: an index past the end, an area outside the
 * image, a component the image lacks, encode parameters that do not fit. */
#define EJ2K_ERR_REQUEST 6
/* The caller's stop flag was raised. */
#define EJ2K_ERR_STOPPED 7
/* A defect in the library (a caught Rust panic). */
#define EJ2K_ERR_INTERNAL 8

/* The library's version, "MAJOR.MINOR.PATCH"; a static string. */
const char *ej2k_version(void);

/* The library's ABI version: EMUELLA_J2K_ABI_VERSION of the header it was
 * built with. */
uint32_t ej2k_abi_version(void);

/* A static name for a status code ("EJ2K_ERR_CORRUPT", ...). */
const char *ej2k_status_name(ej2k_status status);

/* The message of the last failing call on this thread, or "" when the last
 * call succeeded. The string stays valid until the next ej2k_ call on this
 * thread (other than ej2k_last_error, ej2k_status_name, ej2k_version and
 * ej2k_abi_version). */
const char *ej2k_last_error(void);

/* --------------------------------------------------------------- buffers */

/* Bytes the library made: an encoded codestream or file. */
typedef struct ej2k_buffer ej2k_buffer;

/* The buffer's bytes and their count; valid until ej2k_buffer_free. */
ej2k_status ej2k_buffer_get(const ej2k_buffer *buffer, const uint8_t **data,
                            size_t *size);

void ej2k_buffer_free(ej2k_buffer *buffer);

/* ------------------------------------------------------------ stop flags */

/* A flag another thread raises to stop a decode in progress. */
typedef struct ej2k_stop ej2k_stop;

ej2k_status ej2k_stop_new(ej2k_stop **out);
/* Raise the flag: decodes using it end soon with EJ2K_ERR_STOPPED. */
ej2k_status ej2k_stop_raise(const ej2k_stop *stop);
/* Lower the flag again, for reuse. */
ej2k_status ej2k_stop_reset(const ej2k_stop *stop);
/* Free the flag; no decode may still be using it. */
void ej2k_stop_free(ej2k_stop *stop);

/* ----------------------------------------------------------------- files */

/* What a buffer holds. */
#define EJ2K_KIND_CODESTREAM 0 /* a bare codestream (J2K, J2C, JHC) */
#define EJ2K_KIND_JP2 1        /* a JP2 or JPH file */
#define EJ2K_KIND_JPX 2        /* a JPX file */
#define EJ2K_KIND_MJ2 3        /* a Motion JPEG 2000 file (or ISO media with mjp2) */

typedef struct ej2k_file_info {
    uint32_t struct_size;
    uint32_t kind;          /* EJ2K_KIND_* */
    /* The codestreams to open by index: one for a codestream or JP2 file,
     * the codestreams of a JPX file, the frames of an MJ2 file. */
    uint32_t count;
    uint8_t brand[4];       /* the file type's brand; zeros for a codestream */
    /* MJ2 only: the track's size and its time units a second. */
    uint32_t mj2_width;
    uint32_t mj2_height;
    uint32_t mj2_timescale;
    /* Appended (a struct_size of 28 still serves): MJ2 only, the track's field
     * coding box, its field count (1 or 2) and order (ISO/IEC 15444-3: 1 the
     * top field stored first, 6 the bottom; QuickTime's 9 and 14 too), 0 and 0
     * where it has none; and the movie's tracks of every kind. */
    uint32_t mj2_field_count;
    uint32_t mj2_field_order;
    uint32_t mj2_track_count;
} ej2k_file_info;

/* Identify data and count its codestreams or frames. */
ej2k_status ej2k_probe(const uint8_t *data, size_t size, ej2k_file_info *out);

typedef struct ej2k_frame_info {
    uint32_t struct_size;
    uint32_t duration;          /* in the track's timescale */
    uint64_t time;              /* when it begins, in the track's timescale */
    uint32_t has_second_field;  /* the frame is interlaced as two codestreams */
    uint32_t reserved;
} ej2k_frame_info;

/* Frame `index` of an MJ2 file: its timing. */
ej2k_status ej2k_mj2_frame_info(const uint8_t *data, size_t size,
                                uint32_t index, ej2k_frame_info *out);

/* Write codestreams (one a frame, all of one size and the same components)
 * as a Motion JPEG 2000 file of one video track: `timescale` units a second,
 * each frame `frame_duration` long (25 and 1 for 25 frames a second). */
ej2k_status ej2k_write_mj2(const uint8_t *const *codestreams,
                           const size_t *sizes, size_t count,
                           uint32_t timescale, uint32_t frame_duration,
                           ej2k_buffer **out);

/* Write frames of two fields each as a Motion JPEG 2000 file of one video
 * track, with a field coding box: frame n is `first[n]`, stored first, and
 * `second[n]`; `top_first` (0 or 1) says whether the first fields hold the
 * frames' top lines. Fields of a frame are as wide, the top one as tall as
 * the bottom or a row taller. */
ej2k_status ej2k_write_mj2_fields(const uint8_t *const *first,
                                  const size_t *first_sizes,
                                  const uint8_t *const *second,
                                  const size_t *second_sizes, size_t count,
                                  uint32_t timescale, uint32_t frame_duration,
                                  uint32_t top_first, ej2k_buffer **out);

/* Write codestreams into one JPX file, one compositing layer each.
 * `color_spaces` (may be NULL) gives each codestream's enumerated colour
 * space (Table M.25: 16 sRGB, 17 greyscale, 18 sYCC, ...); where none is
 * given, sRGB for three components or more and greyscale for fewer.
 * `fragment_size`, when not 0, splits each codestream into fragments of at
 * most that many bytes. */
ej2k_status ej2k_write_jpx(const uint8_t *const *codestreams,
                           const size_t *sizes, size_t count,
                           const uint32_t *color_spaces,
                           size_t color_space_count, size_t fragment_size,
                           ej2k_buffer **out);

/* Compositing layers' opacity (ej2k_jpx_layer.opacity). */
#define EJ2K_OPACITY_NONE 0
#define EJ2K_OPACITY_LAST 1
#define EJ2K_OPACITY_LAST_PREMULTIPLIED 2
#define EJ2K_OPACITY_CHROMA_KEY 3

/* An instruction's fields (ej2k_jpx_instruction.fields), ITYP's bits. */
#define EJ2K_INSTRUCTION_OFFSET 0x01
#define EJ2K_INSTRUCTION_SIZE 0x02
#define EJ2K_INSTRUCTION_LIFE 0x08
#define EJ2K_INSTRUCTION_CROP 0x20
#define EJ2K_INSTRUCTION_ROTATION 0x40

/* A layer's codestream and its place on the registration grid. */
typedef struct ej2k_jpx_registration {
    uint16_t codestream;
    uint8_t xr, yr, xo, yo;
} ej2k_jpx_registration;

/* A compositing layer. */
typedef struct ej2k_jpx_layer {
    /* Its codestreams, registered; none for the codestream of its number. */
    const ej2k_jpx_registration *codestreams;
    size_t num_codestreams;
    uint16_t grid_x, grid_y; /* the registration grid; 0 is taken as 1 */
    uint32_t opacity;        /* EJ2K_OPACITY_* */
    const int64_t *chroma_key; /* one value a colour channel */
    size_t num_chroma_key;
    /* (channel, type, association) triples: 3 * num_channel_definitions */
    const uint16_t *channel_definitions;
    size_t num_channel_definitions;
    /* Non-zero for H.273 code points (colr method 5). */
    uint32_t has_colour_params;
    uint16_t primaries, transfer, matrix, full_range;
    /* Each channel's pixel format, Table M.35bis codes; none for integers. */
    const uint16_t *pixel_formats;
    size_t num_pixel_formats;
} ej2k_jpx_layer;

/* A compositing instruction: the fields `fields` names. */
typedef struct ej2k_jpx_instruction {
    uint32_t fields; /* EJ2K_INSTRUCTION_*, or-ed; every one of a set alike */
    uint32_t x, y, width, height;
    uint32_t life, persist, next_use;
    uint32_t crop_x, crop_y, crop_width, crop_height;
    uint32_t quarter_turns, flip;
} ej2k_jpx_instruction;

/* An instruction set: REPT (65535 without end) and milliseconds a tick. */
typedef struct ej2k_jpx_set {
    uint32_t repeat;
    uint32_t tick;
    const ej2k_jpx_instruction *instructions;
    size_t num_instructions;
} ej2k_jpx_set;

/* A compositing group of an extension: its layers, then its sets. */
typedef struct ej2k_jpx_group {
    const ej2k_jpx_layer *layers;
    size_t num_layers;
    const ej2k_jpx_set *sets;
    size_t num_sets;
} ej2k_jpx_group;

/* A compositing layer extensions box: `repeat` replicas of `codestreams`
 * codestreams (the last ones given) and its groups' layers. */
typedef struct ej2k_jpx_extension {
    uint32_t repeat;
    size_t codestreams;
    const ej2k_jpx_group *groups;
    size_t num_groups;
    uint32_t has_life_start;
    uint32_t life_start_ms;
} ej2k_jpx_extension;

/* Options of ej2k_write_jpx_with. */
typedef struct ej2k_jpx_options {
    uint32_t struct_size;
    const uint32_t *color_spaces; /* enumerated, one a layer */
    size_t num_color_spaces;
    size_t fragment_size;         /* 0 for contiguous codestreams */
    const ej2k_jpx_layer *layers; /* none: one a codestream */
    size_t num_layers;
    uint32_t has_composition;     /* non-zero: the next five */
    uint32_t width, height, loops;
    const ej2k_jpx_set *sets;
    size_t num_sets;
    const ej2k_jpx_extension *extensions;
    size_t num_extensions;
    uint32_t multiple_codestreams; /* the extensions' codestreams in a j2cx */
} ej2k_jpx_options;

/* Fill options with the defaults; pass sizeof(*options). */
ej2k_status ej2k_jpx_options_init(ej2k_jpx_options *options, size_t struct_size);

/* Write codestreams into one JPX file with layers, a composition and
 * compositing layer extensions, as `options` says. */
ej2k_status ej2k_write_jpx_with(const uint8_t *const *codestreams,
                                const size_t *sizes, size_t count,
                                const ej2k_jpx_options *options,
                                ej2k_buffer **out);

/* ----------------------------------------------------------- codestreams */

/* One codestream chosen from a buffer, with its file's header information.
 * The handle holds its own copy of the codestream's bytes. */
typedef struct ej2k_codestream ej2k_codestream;

/* ej2k_open flags. */
#define EJ2K_OPEN_SECOND_FIELD 0x1u /* MJ2: the frame's second field alone */
#define EJ2K_OPEN_FIRST_FIELD 0x2u  /* MJ2: the frame's first field alone */

/* Open codestream `index` of data: 0 for a codestream or a JP2 or JPH file,
 * the codestream of a JPX file, or the frame of an MJ2 file. A frame of two
 * fields decodes, without either field flag, to both woven into the frame
 * (the top field's rows the even ones; an area is then refused); its info and
 * bytes are the first field's. Reads the main header and the tile-part
 * markers only. */
ej2k_status ej2k_open(const uint8_t *data, size_t size, uint32_t index,
                      uint32_t flags, ej2k_codestream **out);

void ej2k_codestream_free(ej2k_codestream *codestream);

/* The codestream's own bytes (inside its file, joined where in fragments);
 * valid until ej2k_codestream_free. */
ej2k_status ej2k_codestream_bytes(const ej2k_codestream *codestream,
                                  const uint8_t **data, size_t *size);

typedef struct ej2k_image_info {
    uint32_t struct_size;
    /* The image on the reference grid: x0 <= x < x1, y0 <= y < y1. */
    uint32_t x0, y0, x1, y1;
    /* The tile grid's origin, tile size, and tiles across and down. */
    uint32_t tile_x0, tile_y0, tile_width, tile_height;
    uint32_t tiles_across, tiles_down;
    uint32_t num_components;
    /* From the file's header boxes, where the codestream is in a file. */
    uint32_t has_jp2_header;
    uint32_t has_color_space;  /* color_space holds an enumerated space */
    uint32_t color_space;      /* 16 sRGB, 17 greyscale, 18 sYCC, ... */
    uint32_t has_icc;          /* a colr box carries an ICC profile */
    uint32_t has_palette;      /* a pclr box */
    uint32_t num_channel_definitions; /* entries of a cdef box */
} ej2k_image_info;

/* The codestream's image and tile geometry, without decoding. */
ej2k_status ej2k_codestream_info(const ej2k_codestream *codestream,
                                 ej2k_image_info *out);

typedef struct ej2k_component_info {
    uint32_t struct_size;
    uint32_t precision;  /* bits a sample */
    uint32_t is_signed;
    uint32_t dx, dy;     /* subsampling on the reference grid */
    uint32_t width, height; /* samples at full resolution */
} ej2k_component_info;

/* Component `index` of the codestream, as its SIZ marker states it. */
ej2k_status ej2k_codestream_component(const ej2k_codestream *codestream,
                                      uint32_t index,
                                      ej2k_component_info *out);

/* --------------------------------------------------------------- decoding */

typedef struct ej2k_decode_options {
    uint32_t struct_size;
    uint32_t reduce;     /* resolution levels to discard; each halves the size */
    uint32_t layers;     /* quality layers to decode; 0 for all */
    uint32_t threads;    /* threads to decode on; 0 or 1 the calling thread */
    /* An area of the reference grid at full resolution, clipped to the
     * image, used where use_area is true: x0 <= x < x1, y0 <= y < y1. */
    uint32_t use_area;
    uint32_t area_x0, area_y0, area_x1, area_y1;
    /* Present a JP2/JPH/JPX/MJ2 file's channels as its header says: palette
     * indices through the palette, channels ordered by their definitions.
     * On by default; no effect on a bare codestream. */
    uint32_t apply_jp2;
    /* The codestream components to decode, in this order; NULL for all. */
    const uint32_t *components;
    size_t num_components;
    /* The most samples the decoded planes may hold together; 0 no limit. */
    uint64_t max_samples;
    /* A flag that stops the decode when raised; NULL for none. */
    const ej2k_stop *stop;
} ej2k_decode_options;

/* Fill options with the defaults; pass sizeof(*options). */
ej2k_status ej2k_decode_options_init(ej2k_decode_options *options,
                                     size_t struct_size);

/* A decoded image: one plane of int32 samples a component. */
typedef struct ej2k_image ej2k_image;

/* Decode the codestream. `options` may be NULL for the defaults. */
ej2k_status ej2k_decode(const ej2k_codestream *codestream,
                        const ej2k_decode_options *options, ej2k_image **out);

/* ej2k_open, then ej2k_decode: codestream or frame `index` of data. */
ej2k_status ej2k_decode_memory(const uint8_t *data, size_t size,
                               uint32_t index,
                               const ej2k_decode_options *options,
                               ej2k_image **out);

void ej2k_image_free(ej2k_image *image);

/* The number of planes. */
ej2k_status ej2k_image_plane_count(const ej2k_image *image, uint32_t *out);

typedef struct ej2k_plane {
    uint32_t struct_size;
    uint32_t component;  /* the codestream component it comes from */
    uint32_t width, height;
    /* The first column and row on the component's own grid at the
     * reduction decoded. */
    uint32_t x0, y0;
    uint32_t precision;  /* bits a sample */
    uint32_t is_signed;
    uint32_t dx, dy;     /* the component's subsampling */
    /* width * height samples, row by row; valid until ej2k_image_free. */
    const int32_t *data;
} ej2k_plane;

/* Plane `index` of the image. */
ej2k_status ej2k_image_plane(const ej2k_image *image, uint32_t index,
                             ej2k_plane *out);

/* ej2k_image_interleave flags. */
/* Clamp each sample to the output's range as it is, in place of scaling. */
#define EJ2K_INTERLEAVE_CLAMP 0x1u

/* Write the image's planes, which must all have one size, interleaved
 * (RGBRGB...) as unsigned 8-bit (bytes_per_sample 1) or native-endian
 * 16-bit (2) samples. By default each sample is made unsigned (signed ones
 * offset by half their range) and scaled from its precision to the output's
 * (an 8-bit sample to 8 bits unchanged, 12 bits to 16 by v * 65535 / 4095,
 * rounded). With EJ2K_INTERLEAVE_CLAMP samples are clamped to the output's
 * range instead. Rows begin `row_stride` bytes apart (0 for packed rows);
 * dst holds at least (height - 1) * row_stride + width * planes *
 * bytes_per_sample bytes. */
ej2k_status ej2k_image_interleave(const ej2k_image *image,
                                  uint32_t bytes_per_sample, uint32_t flags,
                                  void *dst, size_t dst_size,
                                  size_t row_stride);

/* --------------------------------------------------------------- encoding */

/* Packet progression orders. */
#define EJ2K_PROGRESSION_LRCP 0
#define EJ2K_PROGRESSION_RLCP 1
#define EJ2K_PROGRESSION_RPCL 2
#define EJ2K_PROGRESSION_PCRL 3
#define EJ2K_PROGRESSION_CPRL 4

/* Output formats. */
#define EJ2K_FORMAT_CODESTREAM 0
#define EJ2K_FORMAT_JP2 1 /* a JP2 file, or JPH where ht is set */

/* What a JP2 file says the last component is (ej2k_encode_options.alpha). */
#define EJ2K_ALPHA_AUTO 0          /* straight alpha of 2 or 4 components */
#define EJ2K_ALPHA_NONE 1          /* no channel definitions: all colour */
#define EJ2K_ALPHA_STRAIGHT 2      /* straight alpha (2 or 4 components) */
#define EJ2K_ALPHA_PREMULTIPLIED 3 /* premultiplied alpha (2 or 4) */

/* Digital-cinema profiles (ej2k_encode_options.cinema). */
#define EJ2K_CINEMA_NONE 0
#define EJ2K_CINEMA_2K_24 1 /* 2K at 24 frames a second */
#define EJ2K_CINEMA_2K_48 2 /* 2K at 48 frames a second */
#define EJ2K_CINEMA_4K_24 3 /* 4K at 24 frames a second */

/* The wavelet written as a Part 2 arbitrary kernel (ej2k_encode_options.kernel). */
#define EJ2K_KERNEL_NONE 0  /* the codestream's own 5-3 or 9-7 */
#define EJ2K_KERNEL_REV53 1 /* the reversible 5-3 */
#define EJ2K_KERNEL_IRV53 2 /* an irreversible 5-3 */
#define EJ2K_KERNEL_IRV97 3 /* the 9-7 */

/* Part 2 non-linear point transforms (ej2k_encode_options.nlt). */
#define EJ2K_NLT_NONE 0
#define EJ2K_NLT_GAMMA 1 /* nlt_params: E, S, T, A, B */
#define EJ2K_NLT_TABLE 2 /* nlt_params: dmin, dmax, then the values */
#define EJ2K_NLT_BINARY_COMPLEMENT 3 /* Amendment 3, of every signed component */

/* One component to encode. The component's grid is
 * ceil((x0 + width) / dx) - ceil(x0 / dx) samples across and likewise
 * down, x0, y0, width and height being the image's. */
typedef struct ej2k_component {
    const int32_t *samples;  /* row by row */
    size_t stride;           /* samples from one row's start to the next; 0 the width */
    uint32_t precision;      /* bits a sample, 1 to 31 */
    uint32_t is_signed;
    uint32_t dx, dy;         /* subsampling; 0 is taken as 1 */
} ej2k_component;

typedef struct ej2k_encode_options {
    uint32_t struct_size;
    /* The image's size and origin on the reference grid. */
    uint32_t width, height, x0, y0;
    /* Tile size (0 for one tile) and the tile grid's origin. */
    uint32_t tile_width, tile_height, tile_x0, tile_y0;
    /* Lossless 5-3 where true (default); else 9-7 quantized by step. */
    uint32_t reversible;
    /* The 9-7 quantization step as a fraction of each component's range:
     * 1/256 (default) is about one grey level of an 8-bit image. */
    float step;
    uint32_t levels;                 /* wavelet levels; default 5 */
    uint32_t code_block_width_exp;   /* default 6 (64); sum at most 12 */
    uint32_t code_block_height_exp;  /* default 6 (64) */
    uint32_t progression;            /* EJ2K_PROGRESSION_*; default LRCP */
    uint32_t mct;          /* colour transform over the first three; default on */
    uint32_t ht;           /* HTJ2K code-blocks */
    uint32_t mixed;        /* with ht: HTMIX, each block the smaller coding */
    /* Part 1 code-block style: bypass 0x01, reset 0x02, terminate each pass
     * 0x04, causal 0x08, predictable termination 0x10, segmentation 0x20. */
    uint32_t code_block_style;
    uint32_t sop, eph;     /* SOP before each packet, EPH after its header */
    uint32_t tlm;          /* a TLM marker */
    uint32_t tile_parts_by_resolution; /* needs LRCP, RLCP or RPCL */
    uint32_t format;       /* EJ2K_FORMAT_*; default a codestream */
    uint32_t guard_bits;   /* 0 to 7; default 2 */
    uint32_t threads;      /* threads to code blocks on; default 1 */
    /* Quality layers by rate: each the bits per pixel of the image up to
     * and including it, rising; INFINITY (or HUGE_VAL) for every pass.
     * None for one layer holding every pass. */
    const double *layer_rates;
    size_t num_layer_rates;
    /* Or quality layers by PSNR in decibels, rising, in place of rates. */
    const double *layer_psnr;
    size_t num_layer_psnr;
    /* Precinct size exponents, pairs (width, height) for each resolution,
     * lowest first; none for the largest. num_precincts counts pairs. */
    const uint8_t *precincts;
    size_t num_precincts;
    /* A COM marker's text, NUL-terminated; NULL for none. */
    const char *comment;
    /* With format EJ2K_FORMAT_JP2: an ICC profile in place of the
     * enumerated colour space; NULL for none. */
    const uint8_t *icc_profile;
    size_t icc_profile_size;
    /* Appended after ABI version 1. With format EJ2K_FORMAT_JP2: EJ2K_ALPHA_*,
     * what the last component is; default EJ2K_ALPHA_AUTO. */
    uint32_t alpha;
    /* Appended after ABI version 1: PLT markers listing the length of each
     * packet in each tile-part. */
    uint32_t plt;
    /* Appended after ABI version 1. With format EJ2K_FORMAT_JP2: the
     * enumerated colour space the file names, 16 sRGB, 17 greyscale, 18 sYCC
     * (samples Y, Cb, Cr) or 12 CMYK; 0 (default) for sRGB or greyscale by
     * the number of colours. */
    uint32_t color_space;
    /* Appended after ABI version 1: EJ2K_CINEMA_*, a digital-cinema profile.
     * Three 12-bit unsigned components, as wide or as high as 2048x1080 (2K)
     * or 4096x2160 (4K). Options left at their defaults take the profile's
     * settings: the 9-7 at a step of 1/4096, 5 levels (4K: 6), 32x32
     * code-blocks, its precincts, CPRL, tile-parts by component and TLM; the
     * size is kept within the profile's caps (layer_rates may ask for less).
     * Options the profile does not admit are refused. */
    uint32_t cinema;
    /* Appended after ABI version 1: Part 2 coding. An arbitrary
     * decomposition (DFS): each level's split, finest first, 1 both ways,
     * 2 across, 3 down; it sets the levels. */
    const uint8_t *decomposition;
    size_t num_decomposition;
    /* Sub-level decompositions (ADS): each level's most sub-levels, 1 to 3,
     * finest first (the last for the levels past it), then each sub-band's
     * split, 0 whole, 1 both ways, 2 across, 3 down (none: both ways). No
     * most for no ADS. */
    const uint8_t *sub_levels_most;
    size_t num_sub_levels_most;
    const uint8_t *sub_levels_splits;
    size_t num_sub_levels_splits;
    uint32_t kernel; /* EJ2K_KERNEL_*: the wavelet as an arbitrary kernel (ATK) */
    uint32_t nlt;    /* EJ2K_NLT_* */
    /* An irreversible array-based component transform over every component
     * (with reversible 0): its decoding matrix row by row, count * count
     * values, and each component's offset (none: the level shifts). */
    const float *array_mct;
    size_t num_array_mct;
    const float *array_mct_offsets;
    size_t num_array_mct_offsets;
    /* With bypass in code_block_style, 1 to 3 starts the raw passes at an
     * earlier bit-plane (Annex P); 0 for Part 1's. */
    uint32_t bypass_extension;
    /* Variable DC offsets (DCO, Annex B), one a component, subtracted in
     * place of the level shift; none for the level shifts. */
    const int32_t *dc_offsets;
    size_t num_dc_offsets;
    /* With reversible 0, the dead-zone adjustment, -1 to below 1, of every
     * sub-band (variable scalar quantization, Annex C); 0 for Part 1's. */
    float dead_zone;
    /* EJ2K_NLT_GAMMA's E, S, T, A and B, or EJ2K_NLT_TABLE's dmin, dmax and
     * values (Annex K); the samples are mapped by the curve's inverse. */
    const double *nlt_params;
    size_t num_nlt_params;
    /* With reversible 0, non-zero for trellis coded quantization (Annex D). */
    uint32_t tcq;
} ej2k_encode_options;

/* Fill options with the defaults; pass sizeof(*options). */
ej2k_status ej2k_encode_options_init(ej2k_encode_options *options,
                                     size_t struct_size);

/* Encode `count` components into a codestream or file. */
ej2k_status ej2k_encode(const ej2k_component *components, size_t count,
                        const ej2k_encode_options *options, ej2k_buffer **out);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* EMUELLA_J2K_H */
