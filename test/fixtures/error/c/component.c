#include "error.h"

void exports_error_t_new(error_error_code_t code, error_string_t *message, error_box_error_t *ret) {
    tarantool_tarantool_error_new(code, message, ret);
}

void exports_error_t_new_with_location(error_error_code_t code, error_string_t *message, error_string_t *maybe_file, uint32_t *maybe_line, error_box_error_t *ret) {
    tarantool_tarantool_error_new_with_location(code, message, maybe_file, maybe_line, ret);
}

void exports_error_t_set(error_box_error_t *err_) {
    tarantool_tarantool_error_set(err_);
}

bool exports_error_t_last(error_box_error_t *ret) {
    return tarantool_tarantool_error_last(ret);
}

void exports_error_t_clear(void) {
    tarantool_tarantool_error_clear();
}

void exports_error_t_to_string(error_box_error_t *err_, error_string_t *ret) {
    tarantool_tarantool_error_to_string(err_, ret);
}
