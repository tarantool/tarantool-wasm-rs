#include "key_def.h"

bool exports_key_def_t_tuple_new(key_def_msgpack_value_t *data,
                               key_def_box_tuple_t *ret,
                               key_def_box_error_t *err) {
    return tarantool_tarantool_box_tuple_new(data, ret, err);
}

bool exports_key_def_t_new(key_def_list_key_part_t *parts,
                         key_def_key_def_t *ret,
                         key_def_box_error_t *err) {
    return tarantool_tarantool_key_def_new(
        (tarantool_tarantool_key_def_list_key_part_t *)parts, ret, err);
}

bool exports_key_def_t_duplicate(key_def_key_def_t *key_def,
                               key_def_key_def_t *ret,
                               key_def_box_error_t *err) {
    return tarantool_tarantool_key_def_duplicate(key_def, ret, err);
}

bool exports_key_def_t_merge(key_def_key_def_t *left,
                           key_def_key_def_t *right,
                           key_def_key_def_t *ret,
                           key_def_box_error_t *err) {
    return tarantool_tarantool_key_def_merge(left, right, ret, err);
}

void exports_key_def_t_release(key_def_key_def_t *key_def) {
    tarantool_tarantool_key_def_release(key_def);
}

bool exports_key_def_t_dump_parts(key_def_key_def_t *key_def,
                                key_def_list_key_part_t *ret,
                                key_def_box_error_t *err) {
    return tarantool_tarantool_key_def_dump_parts(
        key_def, (tarantool_tarantool_key_def_list_key_part_t *)ret, err);
}

bool exports_key_def_t_validate_key(key_def_key_def_t *key_def,
                                  key_def_msgpack_value_t *key,
                                  key_def_box_error_t *err) {
    return tarantool_tarantool_key_def_validate_key(key_def, key, err);
}

bool exports_key_def_t_validate_full_key(key_def_key_def_t *key_def,
                                       key_def_msgpack_value_t *key,
                                       key_def_box_error_t *err) {
    return tarantool_tarantool_key_def_validate_full_key(key_def, key, err);
}

bool exports_key_def_t_part_count(key_def_key_def_t *key_def,
                                uint32_t *ret,
                                key_def_box_error_t *err) {
    return tarantool_tarantool_key_def_part_count(key_def, ret, err);
}

bool exports_key_def_t_extract_key(key_def_key_def_t *key_def,
                                 key_def_box_tuple_t *tuple,
                                 key_def_msgpack_value_t *ret,
                                 key_def_box_error_t *err) {
    return tarantool_tarantool_key_def_extract_key(key_def, tuple, ret, err);
}

bool exports_key_def_t_validate_tuple(key_def_key_def_t *key_def,
                                    key_def_box_tuple_t *tuple,
                                    key_def_box_error_t *err) {
    return tarantool_tarantool_key_def_validate_tuple(key_def, tuple, err);
}
