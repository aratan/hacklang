#include "hacklang_cranelift_runtime.h"

#include <stddef.h>
#include <string.h>

_Static_assert(sizeof(HlCraneliftValue) == 16, "HlCraneliftValue size");
_Static_assert(_Alignof(HlCraneliftValue) == 8, "HlCraneliftValue alignment");
_Static_assert(offsetof(HlCraneliftValue, tag) == 0, "tag offset");
_Static_assert(offsetof(HlCraneliftValue, flags) == 4, "flags offset");
_Static_assert(offsetof(HlCraneliftValue, payload) == 8, "payload offset");
_Static_assert(sizeof(HlCraneliftMapEntry) == 32, "HlCraneliftMapEntry size");
_Static_assert(_Alignof(HlCraneliftMapEntry) == 8, "HlCraneliftMapEntry alignment");
_Static_assert(offsetof(HlCraneliftMapEntry, key) == 0, "map key offset");
_Static_assert(offsetof(HlCraneliftMapEntry, value) == 16, "map value offset");

typedef int32_t (*truthy_fn)(const HlCraneliftValue *, uint8_t *);
typedef int32_t (*binary_fn)(const HlCraneliftValue *, const HlCraneliftValue *, HlCraneliftValue *);
typedef int32_t (*print_fn)(HlCraneliftContext *, const HlCraneliftValue *);
typedef int32_t (*output_copy_fn)(const HlCraneliftContext *, uint8_t *, size_t, size_t *);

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

    HlCraneliftContext *string_context = NULL;
    if (hl_cranelift_context_create(100, 1024, &string_context) != HL_RUNTIME_OK || string_context == NULL) return 19;
    const uint8_t string_bytes[] = { 'A', 0, 'B' };
    HlCraneliftValue string_one = { HL_VALUE_BOOL, 0, 0 };
    HlCraneliftValue string_two = { HL_VALUE_NUMBER, 0, 0 };
    const HlCraneliftValue print_number = { HL_VALUE_NUMBER, 0, 0x4029000000000000ULL };
    const HlCraneliftValue print_bool = { HL_VALUE_BOOL, 0, 0 };
    uint8_t output[64] = {0};
    size_t output_length = 0;
    if (hl_cranelift_print(string_context, &print_number) != HL_RUNTIME_OK) return 61;
    if (hl_cranelift_print(string_context, &print_bool) != HL_RUNTIME_OK) return 62;
    if (hl_cranelift_string_new(string_context, string_bytes, sizeof(string_bytes), &string_one) != HL_RUNTIME_OK) return 20;
    if (hl_cranelift_string_new(string_context, string_bytes, sizeof(string_bytes), &string_two) != HL_RUNTIME_OK) return 21;
    if (hl_cranelift_print(string_context, &string_one) != HL_RUNTIME_OK) return 63;
    if (hl_cranelift_context_output_copy(string_context, output, sizeof(output), &output_length) != HL_RUNTIME_OK) return 64;
    const uint8_t expected_output[] = { '1','2','.','5','\\n','f','a','l','s','e','\\n','A',0,'B','\\n' };
    if (output_length != sizeof(expected_output) || memcmp(output, expected_output, sizeof(expected_output)) != 0) return 65;
    if (hl_cranelift_context_output_clear(string_context) != HL_RUNTIME_OK) return 66;
    if (hl_cranelift_context_output_copy(string_context, output, sizeof(output), &output_length) != HL_RUNTIME_OK || output_length != 0) return 67;
    uint8_t strings_equal = 0;
    if (hl_cranelift_string_equal(string_context, &string_one, &string_two, &strings_equal) != HL_RUNTIME_OK) return 22;
    if (strings_equal != 1) return 23;
    uint8_t string_truth = 0;
    if (hl_cranelift_string_truthy(string_context, &string_one, &string_truth) != HL_RUNTIME_OK || string_truth != 1) return 24;
    uint8_t copied_string[3] = {0};
    size_t copied_length = 0;
    if (hl_cranelift_string_copy(string_context, &string_one, copied_string, sizeof(copied_string), &copied_length) != HL_RUNTIME_OK) return 25;
    if (copied_length != sizeof(string_bytes) || memcmp(copied_string, string_bytes, sizeof(string_bytes)) != 0) return 26;

    const uint8_t unicode_text[] = { 0xC3, 0xB1, 'A' };
    HlCraneliftValue unicode_value = { HL_VALUE_BOOL, 0, 0 };
    if (hl_cranelift_string_new(string_context, unicode_text, sizeof(unicode_text), &unicode_value) != HL_RUNTIME_OK) return 30;
    size_t character_count = 0;
    if (hl_cranelift_string_len(string_context, &unicode_value, &character_count) != HL_RUNTIME_OK || character_count != 2) return 31;
    const HlCraneliftValue first_index = { HL_VALUE_NUMBER, 0, 0 };
    HlCraneliftValue first_character = { HL_VALUE_BOOL, 0, 0 };
    if (hl_cranelift_string_index(string_context, &unicode_value, &first_index, &first_character) != HL_RUNTIME_OK) return 32;
    uint8_t first_character_bytes[4] = {0};
    size_t first_character_length = 0;
    if (hl_cranelift_string_copy(string_context, &first_character, first_character_bytes,
            sizeof(first_character_bytes), &first_character_length) != HL_RUNTIME_OK) return 33;
    if (first_character_length != 2 || memcmp(first_character_bytes, unicode_text, 2) != 0) return 34;
    const HlCraneliftValue invalid_index = { HL_VALUE_NUMBER, 0, 0x4000000000000000ULL };
    const HlCraneliftValue before_index = first_character;
    if (hl_cranelift_string_index(string_context, &unicode_value, &invalid_index, &first_character) != HL_RUNTIME_OUT_OF_BOUNDS) return 35;
    if (memcmp(&before_index, &first_character, sizeof(first_character)) != 0) return 36;

    const HlCraneliftValue array_items[] = {
        { HL_VALUE_NUMBER, 0, 0x4014000000000000ULL },
        { HL_VALUE_BOOL, 0, 1 },
        string_one
    };
    HlCraneliftValue array_value = { HL_VALUE_BOOL, 0, 0 };
    if (hl_cranelift_array_new(string_context, array_items, 3, &array_value) != HL_RUNTIME_OK) return 37;
    size_t array_length = 0;
    if (hl_cranelift_array_len(string_context, &array_value, &array_length) != HL_RUNTIME_OK || array_length != 3) return 38;
    uint8_t array_truth = 0;
    if (hl_cranelift_array_truthy(string_context, &array_value, &array_truth) != HL_RUNTIME_OK || array_truth != 1) return 39;
    HlCraneliftValue array_clone = { HL_VALUE_BOOL, 0, 0 };
    if (hl_cranelift_array_clone(string_context, &array_value, &array_clone) != HL_RUNTIME_OK) return 40;
    const HlCraneliftValue zero_index = { HL_VALUE_NUMBER, 0, 0 };
    const HlCraneliftValue replacement_number = { HL_VALUE_NUMBER, 0, 0x4024000000000000ULL };
    if (hl_cranelift_array_set(string_context, &array_value, &zero_index, &replacement_number) != HL_RUNTIME_OK) return 41;
    HlCraneliftValue clone_first = { HL_VALUE_BOOL, 0, 0 };
    if (hl_cranelift_array_get(string_context, &array_clone, &zero_index, &clone_first) != HL_RUNTIME_OK) return 42;
    double clone_first_number = 0.0;
    memcpy(&clone_first_number, &clone_first.payload, sizeof(clone_first_number));
    if (clone_first.tag != HL_VALUE_NUMBER || clone_first_number != 5.0) return 43;
    uint8_t arrays_equal = 1;
    if (hl_cranelift_value_equal_context(string_context, &array_value, &array_clone, &arrays_equal) != HL_RUNTIME_OK || arrays_equal != 0) return 44;

    const HlCraneliftMapEntry map_items[] = {
        { string_one, { HL_VALUE_NUMBER, 0, 0x40BF900000000000ULL } },
        { { HL_VALUE_NUMBER, 0, 0x4000000000000000ULL }, string_one }
    };
    HlCraneliftValue map_value = { HL_VALUE_BOOL, 0, 0 };
    if (hl_cranelift_map_new(string_context, map_items, 2, &map_value) != HL_RUNTIME_OK) return 45;
    size_t map_length = 0;
    if (hl_cranelift_map_len(string_context, &map_value, &map_length) != HL_RUNTIME_OK || map_length != 2) return 46;
    uint8_t map_truth = 0;
    if (hl_cranelift_map_truthy(string_context, &map_value, &map_truth) != HL_RUNTIME_OK || map_truth != 1) return 47;
    HlCraneliftValue map_clone = { HL_VALUE_BOOL, 0, 0 };
    if (hl_cranelift_map_clone(string_context, &map_value, &map_clone) != HL_RUNTIME_OK) return 48;
    HlCraneliftValue map_result = { HL_VALUE_BOOL, 0, 0 };
    if (hl_cranelift_map_get(string_context, &map_value, &string_one, &map_result) != HL_RUNTIME_OK) return 49;
    double map_number = 0.0;
    memcpy(&map_number, &map_result.payload, sizeof(map_number));
    if (map_result.tag != HL_VALUE_NUMBER || map_number != 8080.0) return 50;
    const HlCraneliftValue updated_port = { HL_VALUE_NUMBER, 0, 0x40C3880000000000ULL };
    if (hl_cranelift_map_set(string_context, &map_value, &string_one, &updated_port) != HL_RUNTIME_OK) return 51;
    if (hl_cranelift_map_get(string_context, &map_clone, &string_one, &map_result) != HL_RUNTIME_OK) return 52;
    memcpy(&map_number, &map_result.payload, sizeof(map_number));
    if (map_number != 8080.0) return 53;
    const HlCraneliftValue missing_key = { HL_VALUE_BOOL, 0, 1 };
    const HlCraneliftValue before_missing = map_result;
    if (hl_cranelift_map_get(string_context, &map_value, &missing_key, &map_result) != HL_RUNTIME_KEY_NOT_FOUND) return 54;
    if (memcmp(&before_missing, &map_result, sizeof(map_result)) != 0) return 55;

    uint8_t maps_equal = 1;
    if (hl_cranelift_value_equal_context(string_context, &map_value, &map_clone, &maps_equal) != HL_RUNTIME_OK || maps_equal != 0) return 56;
    if (hl_cranelift_map_set(string_context, &map_value, &missing_key, &string_one) != HL_RUNTIME_OK) return 57;
    if (hl_cranelift_map_len(string_context, &map_value, &map_length) != HL_RUNTIME_OK || map_length != 3) return 58;
    if (hl_cranelift_map_get(string_context, &map_value, &missing_key, &map_result) != HL_RUNTIME_OK) return 59;
    if (memcmp(&map_result, &string_one, sizeof(map_result)) != 0) return 60;
    const uint8_t invalid_utf8[] = { 0xC3, 0x28 };
    const HlCraneliftValue before_invalid = string_two;
    if (hl_cranelift_string_new(string_context, invalid_utf8, sizeof(invalid_utf8), &string_two) != HL_RUNTIME_INVALID_UTF8) return 27;
    if (memcmp(&before_invalid, &string_two, sizeof(string_two)) != 0) return 28;
    if (hl_cranelift_context_destroy(string_context) != HL_RUNTIME_OK) return 29;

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
