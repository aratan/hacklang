#ifndef HACKLANG_CRANELIFT_RUNTIME_H
#define HACKLANG_CRANELIFT_RUNTIME_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

enum {
    HL_VALUE_NUMBER = 1,
    HL_VALUE_BOOL = 2
};

enum {
    HL_RUNTIME_OK = 0,
    HL_RUNTIME_NULL_POINTER = 1,
    HL_RUNTIME_UNSUPPORTED_TAG = 2,
    HL_RUNTIME_MALFORMED_VALUE = 3,
    HL_RUNTIME_DIVISION_BY_ZERO = 4
};

typedef struct HlCraneliftValue {
    uint32_t tag;
    uint32_t flags;
    uint64_t payload;
} HlCraneliftValue;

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
