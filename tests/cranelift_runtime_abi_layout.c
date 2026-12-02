#include "hacklang_cranelift_runtime.h"

#include <stddef.h>
#include <string.h>

_Static_assert(sizeof(HlCraneliftValue) == 16, "HlCraneliftValue size");
_Static_assert(_Alignof(HlCraneliftValue) == 8, "HlCraneliftValue alignment");
_Static_assert(offsetof(HlCraneliftValue, tag) == 0, "tag offset");
_Static_assert(offsetof(HlCraneliftValue, flags) == 4, "flags offset");
_Static_assert(offsetof(HlCraneliftValue, payload) == 8, "payload offset");

typedef int32_t (*truthy_fn)(const HlCraneliftValue *, uint8_t *);
typedef int32_t (*binary_fn)(const HlCraneliftValue *, const HlCraneliftValue *, HlCraneliftValue *);

static truthy_fn const check_truthy_signature = hl_cranelift_value_truthy;
static binary_fn const check_add_signature = hl_cranelift_number_add;

int main(void) {
    const double six = 6.0;
    const double seven = 7.0;
    uint64_t six_bits = 0;
    uint64_t seven_bits = 0;
    memcpy(&six_bits, &six, sizeof(six_bits));
    memcpy(&seven_bits, &seven, sizeof(seven_bits));

    const HlCraneliftValue left = { HL_VALUE_NUMBER, 0, six_bits };
    const HlCraneliftValue right = { HL_VALUE_NUMBER, 0, seven_bits };
    HlCraneliftValue result = { HL_VALUE_BOOL, 0, 0 };
    uint8_t truth = 0;

    if (!check_truthy_signature || !check_add_signature) return 1;

    HlCraneliftContext *context = NULL;
    if (hl_cranelift_context_create(2, 1024, &context) != HL_RUNTIME_OK || context == NULL) return 10;
    if (hl_cranelift_context_consume_step(context) != HL_RUNTIME_OK) return 11;
    if (hl_cranelift_context_consume_step(context) != HL_RUNTIME_OK) return 12;
    if (hl_cranelift_context_consume_step(context) != HL_RUNTIME_RESOURCE_LIMIT) return 13;
    uint8_t diagnostic[128] = {0};
    size_t diagnostic_length = 0;
    int32_t diagnostic_code = 0;
    if (hl_cranelift_context_last_error(context, diagnostic, sizeof(diagnostic),
            &diagnostic_length, &diagnostic_code) != HL_RUNTIME_OK) return 14;
    if (diagnostic_code != HL_RUNTIME_RESOURCE_LIMIT) return 15;
    if (diagnostic_length != strlen("evaluation step budget exceeded")) return 16;
    if (memcmp(diagnostic, "evaluation step budget exceeded", diagnostic_length) != 0) return 17;
    if (hl_cranelift_context_destroy(context) != HL_RUNTIME_OK) return 18;

    if (hl_cranelift_number_add(&left, &right, &result) != HL_RUNTIME_OK) return 2;

    double actual = 0.0;
    memcpy(&actual, &result.payload, sizeof(actual));
    if (result.tag != HL_VALUE_NUMBER || actual != 13.0) return 3;
    if (hl_cranelift_value_truthy(&result, &truth) != HL_RUNTIME_OK) return 4;
    if (truth != 1) return 5;

    const HlCraneliftValue zero = { HL_VALUE_NUMBER, 0, 0 };
    const HlCraneliftValue before_division = result;
    if (hl_cranelift_number_div(&left, &zero, &result) != HL_RUNTIME_DIVISION_BY_ZERO) return 8;
    if (memcmp(&before_division, &result, sizeof(result)) != 0) return 9;

    const HlCraneliftValue malformed = { HL_VALUE_BOOL, 0, 2 };
    const HlCraneliftValue before = result;
    if (hl_cranelift_number_add(&malformed, &right, &result) != HL_RUNTIME_UNSUPPORTED_TAG) return 6;
    if (memcmp(&before, &result, sizeof(result)) != 0) return 7;
    return 0;
}
