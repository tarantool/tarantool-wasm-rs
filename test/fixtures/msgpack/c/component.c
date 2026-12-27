#include "msgpack.h"

bool exports_msgpack_t_encode(msgpack_list_u8_t *data, msgpack_list_u8_t *ret,
                              msgpack_box_error_t *err) {
    msgpack_string_t json = {data->ptr, data->len};
    tarantool_tarantool_types_msgpack_value_t value;
    bool ok = tarantool_tarantool_msgpack_from_json(&json, &value, err);
    msgpack_list_u8_free(data);
    if (ok) {
        *ret = (msgpack_list_u8_t){value.ptr, value.len};
    }
    return ok;
}

bool exports_msgpack_t_decode(msgpack_list_u8_t *data, msgpack_list_u8_t *ret,
                              msgpack_box_error_t *err) {
    tarantool_tarantool_types_msgpack_value_t value = {data->ptr, data->len};
    msgpack_string_t json;
    bool ok = tarantool_tarantool_msgpack_to_json(&value, &json, err);
    msgpack_list_u8_free(data);
    if (ok) {
        *ret = (msgpack_list_u8_t){json.ptr, json.len};
    }
    return ok;
}
