#ifndef HACKLANG_CRANELIFT_RUNTIME_H
#define HACKLANG_CRANELIFT_RUNTIME_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

enum {
    HL_VALUE_NUMBER = 1,
    HL_VALUE_BOOL = 2,
    HL_VALUE_STRING = 3,
    HL_VALUE_ARRAY = 4,
    HL_VALUE_MAP = 5
};

enum {
    HL_RUNTIME_OK = 0,
    HL_RUNTIME_NULL_POINTER = 1,
    HL_RUNTIME_UNSUPPORTED_TAG = 2,
    HL_RUNTIME_MALFORMED_VALUE = 3,
    HL_RUNTIME_DIVISION_BY_ZERO = 4,
    HL_RUNTIME_OUT_OF_MEMORY = 5,
    HL_RUNTIME_INVALID_LIMIT = 6,
    HL_RUNTIME_RESOURCE_LIMIT = 7,
    HL_RUNTIME_BUFFER_TOO_SMALL = 8,
    HL_RUNTIME_INVALID_UTF8 = 9,
    HL_RUNTIME_INVALID_INDEX = 10,
    HL_RUNTIME_OUT_OF_BOUNDS = 11,
    HL_RUNTIME_KEY_NOT_FOUND = 12,
    HL_RUNTIME_END_OF_INPUT = 13,
    HL_RUNTIME_IO_ERROR = 14,
    HL_RUNTIME_PERMISSION_DENIED = 15,
    HL_RUNTIME_INVALID_PATH = 16
};

typedef struct HlCraneliftContext HlCraneliftContext;

typedef struct HlCraneliftValue {
    uint32_t tag;
    uint32_t flags;
    uint64_t payload;
} HlCraneliftValue;

int32_t hl_cranelift_context_create(
    uint64_t max_eval_steps,
    uint64_t max_heap_bytes,
    HlCraneliftContext **out_context
);
int32_t hl_cranelift_context_destroy(HlCraneliftContext *context);
int32_t hl_cranelift_context_consume_step(HlCraneliftContext *context);
int32_t hl_cranelift_context_record_error(HlCraneliftContext *context, int32_t error_code);
int32_t hl_cranelift_context_last_error(
    const HlCraneliftContext *context,
    uint8_t *out_message,
    size_t capacity,
    size_t *out_length,
    int32_t *out_error_code
);

int32_t hl_cranelift_print(
    HlCraneliftContext *context,
    const HlCraneliftValue *value
);
int32_t hl_cranelift_io_read_line(
    HlCraneliftContext *context,
    HlCraneliftValue *out_value
);
int32_t hl_cranelift_fs_read(
    HlCraneliftContext *context,
    const HlCraneliftValue *path_value,
    HlCraneliftValue *out_value
);
int32_t hl_cranelift_fs_write(
    HlCraneliftContext *context,
    const HlCraneliftValue *path_value,
    const HlCraneliftValue *content_value,
    HlCraneliftValue *out_value
);
int32_t hl_cranelift_context_output_copy(
    const HlCraneliftContext *context,
    uint8_t *out_bytes,
    size_t capacity,
    size_t *out_length
);
int32_t hl_cranelift_context_output_clear(HlCraneliftContext *context);

int32_t hl_cranelift_value_equal_context(
    const HlCraneliftContext *context,
    const HlCraneliftValue *left,
    const HlCraneliftValue *right,
    uint8_t *out_bool
);
typedef struct HlCraneliftMapEntry {
    HlCraneliftValue key;
    HlCraneliftValue value;
} HlCraneliftMapEntry;

int32_t hl_cranelift_map_new(
    HlCraneliftContext *context,
    const HlCraneliftMapEntry *entries,
    size_t length,
    HlCraneliftValue *out_map
);
int32_t hl_cranelift_map_clone(
    HlCraneliftContext *context,
    const HlCraneliftValue *map,
    HlCraneliftValue *out_map
);
int32_t hl_cranelift_map_len(
    const HlCraneliftContext *context,
    const HlCraneliftValue *map,
    size_t *out_length
);
int32_t hl_cranelift_map_truthy(
    const HlCraneliftContext *context,
    const HlCraneliftValue *map,
    uint8_t *out_bool
);
int32_t hl_cranelift_map_get(
    HlCraneliftContext *context,
    const HlCraneliftValue *map,
    const HlCraneliftValue *key,
    HlCraneliftValue *out_value
);
int32_t hl_cranelift_map_set(
    HlCraneliftContext *context,
    const HlCraneliftValue *map,
    const HlCraneliftValue *key,
    const HlCraneliftValue *value
);

int32_t hl_cranelift_array_new(
    HlCraneliftContext *context,
    const HlCraneliftValue *items,
    size_t length,
    HlCraneliftValue *out_array
);
int32_t hl_cranelift_array_clone(
    HlCraneliftContext *context,
    const HlCraneliftValue *array,
    HlCraneliftValue *out_array
);
int32_t hl_cranelift_array_len(
    const HlCraneliftContext *context,
    const HlCraneliftValue *array,
    size_t *out_length
);
int32_t hl_cranelift_array_truthy(
    const HlCraneliftContext *context,
    const HlCraneliftValue *array,
    uint8_t *out_bool
);
int32_t hl_cranelift_array_get(
    HlCraneliftContext *context,
    const HlCraneliftValue *array,
    const HlCraneliftValue *index,
    HlCraneliftValue *out_value
);
int32_t hl_cranelift_array_set(
    HlCraneliftContext *context,
    const HlCraneliftValue *array,
    const HlCraneliftValue *index,
    const HlCraneliftValue *value
);

int32_t hl_cranelift_string_new(
    HlCraneliftContext *context,
    const uint8_t *bytes,
    size_t length,
    HlCraneliftValue *out_value
);
int32_t hl_cranelift_string_truthy(
    const HlCraneliftContext *context,
    const HlCraneliftValue *value,
    uint8_t *out_bool
);
int32_t hl_cranelift_string_equal(
    const HlCraneliftContext *context,
    const HlCraneliftValue *left,
    const HlCraneliftValue *right,
    uint8_t *out_bool
);
int32_t hl_cranelift_string_len(
    const HlCraneliftContext *context,
    const HlCraneliftValue *value,
    size_t *out_length
);
int32_t hl_cranelift_string_index(
    HlCraneliftContext *context,
    const HlCraneliftValue *value,
    const HlCraneliftValue *index,
    HlCraneliftValue *out_value
);
int32_t hl_cranelift_string_copy(
    const HlCraneliftContext *context,
    const HlCraneliftValue *value,
    uint8_t *out_bytes,
    size_t capacity,
    size_t *out_length
);

int32_t hl_cranelift_value_truthy(
    const HlCraneliftValue *value,
    uint8_t *out_bool
);
int32_t hl_cranelift_value_equal(
    const HlCraneliftValue *left,
    const HlCraneliftValue *right,
    uint8_t *out_bool
);
int32_t hl_cranelift_number_add(
    const HlCraneliftValue *left,
    const HlCraneliftValue *right,
    HlCraneliftValue *out
);
int32_t hl_cranelift_number_sub(
    const HlCraneliftValue *left,
    const HlCraneliftValue *right,
    HlCraneliftValue *out
);
int32_t hl_cranelift_number_mul(
    const HlCraneliftValue *left,
    const HlCraneliftValue *right,
    HlCraneliftValue *out
);
int32_t hl_cranelift_number_div(
    const HlCraneliftValue *left,
    const HlCraneliftValue *right,
    HlCraneliftValue *out
);

#ifdef __cplusplus
}
#endif

#endif
