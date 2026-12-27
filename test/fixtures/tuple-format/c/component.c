#include "tuple_format.h"
#include <string.h>

bool exports_tuple_format_t_key_def_new(tuple_format_list_key_part_t *parts, tuple_format_key_def_t *ret, tuple_format_box_error_t *err) {
    return tarantool_tarantool_key_def_new((tarantool_tarantool_key_def_list_key_part_t *)parts, ret, err);
}

void exports_tuple_format_t_default(tuple_format_tuple_format_t *ret) {
    tarantool_tarantool_tuple_format_default(ret);
}

bool exports_tuple_format_t_new(tuple_format_list_key_def_t *key_defs, tuple_format_tuple_format_t *ret, tuple_format_box_error_t *err) {
    return tarantool_tarantool_tuple_format_new(
        (tarantool_tarantool_tuple_format_list_key_def_t *) key_defs,
        ret,
        err);
}

void exports_tuple_format_t_ref(tuple_format_tuple_format_t *tf) {
    tarantool_tarantool_tuple_format_retain(tf);
}

void exports_tuple_format_t_unref(tuple_format_tuple_format_t *tf) {
    tarantool_tarantool_tuple_format_release(tf);
}
