#include "c_values.h"

// Distinct results expose a lookup that ignores the interface name.
bool exports_c_values_t_bool(bool x) { return x; }
bool exports_docs_adder_nums_t_bool(bool x) { return !x; }

#define NUMBER(name, type)                                            \
    type exports_c_values_t_##name(type x) { return x; }              \
    type exports_docs_adder_nums_t_##name(type x) { return x / 2; }

NUMBER(s8, int8_t)
NUMBER(s16, int16_t)
NUMBER(s32, int32_t)
NUMBER(s64, int64_t)
NUMBER(u8, uint8_t)
NUMBER(u16, uint16_t)
NUMBER(u32, uint32_t)
NUMBER(u64, uint64_t)
NUMBER(f32, float)
NUMBER(f64, double)

uint32_t exports_c_values_t_char(uint32_t x) {
    return x;
}

// Transfer input buffers to the result. The generated post-return functions
// release the buffers after the host has lifted the return value.
void exports_c_values_t_string(c_values_string_t *x, c_values_string_t *ret) {
    *ret = *x;
}

void exports_c_values_t_list(c_values_list_string_t *x, c_values_list_string_t *ret) {
    *ret = *x;
}

bool exports_c_values_t_option(uint8_t *x, uint8_t *ret) {
    if (!x) {
        return false;
    }
    *ret = *x;
    return true;
}

bool exports_c_values_t_result(bool x, bool *ret, c_values_string_t *err) {
    if (!x) {
        c_values_string_dup(err, "error");
        return false;
    }
    *ret = x;
    return true;
}

void exports_c_values_t_tuple(c_values_tuple3_bool_f32_string_t *x,
                              c_values_tuple2_bool_string_t *ret) {
    ret->f0 = x->f0;
    ret->f1 = x->f2;
}

void exports_c_values_t_record(c_values_r_t *x, c_values_r_t *ret) {
    *ret = *x;
}

void exports_c_values_t_variant(c_values_v_t *x, c_values_v_t *ret) {
    *ret = *x;
}

c_values_e_t exports_c_values_t_enum(c_values_e_t x) {
    return x;
}

c_values_f_t exports_c_values_t_flags(c_values_f_t x) {
    return x;
}

bool exports_wasi_cli_run_run(void) {
    return true;
}
