#include "c_bridge.h"

#include <stdlib.h>
#include <string.h>

uint32_t exports_c_bridge_t_schema_version(void) {
    return tarantool_tarantool_database_schema_version();
}

bool exports_c_bridge_t_space_by_name(c_bridge_string_t *name, c_bridge_option_abi_space_t *ret, c_bridge_box_error_t *err) {
    return tarantool_tarantool_database_space_by_name(
        name, (tarantool_tarantool_database_option_space_t *) ret, err);
}

bool exports_c_bridge_t_index_by_name(c_bridge_space_t *space, c_bridge_string_t *name, c_bridge_option_index_t *ret, c_bridge_box_error_t *err) {
    return tarantool_tarantool_database_index_by_name(
        (tarantool_tarantool_database_space_t *) space,
        name,
        (tarantool_tarantool_database_option_index_t *) ret,
        err);
}

bool exports_c_bridge_t_insert(c_bridge_space_t *space, c_bridge_msgpack_value_t *tup, c_bridge_msgpack_value_t *ret, c_bridge_box_error_t *err) {
    tarantool_tarantool_box_tuple_box_tuple_t tuple;
    if (!tarantool_tarantool_database_insert((tarantool_tarantool_database_space_t *) space, tup, &tuple, err)) {
        return false;
    }
    bool ok = tarantool_tarantool_box_tuple_to_bytes(&tuple, ret, err);
    tarantool_tarantool_box_tuple_release(&tuple);
    return ok;
}

bool exports_c_bridge_t_update(c_bridge_index_t *index, c_bridge_msgpack_value_t *key, c_bridge_msgpack_value_t *ops, c_bridge_option_msgpack_value_t *ret, c_bridge_box_error_t *err) {
    tarantool_tarantool_database_option_box_tuple_t tuple;
    if (!tarantool_tarantool_database_update(
            (tarantool_tarantool_database_index_t *) index, key, ops, &tuple, err)) {
        return false;
    }
    ret->is_some = tuple.is_some;
    if (!tuple.is_some) {
        return true;
    }
    bool ok = tarantool_tarantool_box_tuple_to_bytes(&tuple.val, &ret->val, err);
    tarantool_tarantool_box_tuple_release(&tuple.val);
    return ok;
}

bool exports_c_bridge_t_replace(c_bridge_space_t *space, c_bridge_msgpack_value_t *tup, c_bridge_msgpack_value_t *ret, c_bridge_box_error_t *err) {
    tarantool_tarantool_box_tuple_box_tuple_t tuple;
    if (!tarantool_tarantool_database_replace((tarantool_tarantool_database_space_t *) space, tup, &tuple, err)) {
        return false;
    }
    bool ok = tarantool_tarantool_box_tuple_to_bytes(&tuple, ret, err);
    tarantool_tarantool_box_tuple_release(&tuple);
    return ok;
}

bool exports_c_bridge_t_upsert(c_bridge_index_t *index, c_bridge_msgpack_value_t *tup, c_bridge_msgpack_value_t *ops, c_bridge_box_error_t *err) {
    return tarantool_tarantool_database_upsert((tarantool_tarantool_database_index_t *) index, tup, ops, err);
}

bool exports_c_bridge_t_delete(c_bridge_index_t *index, c_bridge_msgpack_value_t *key, c_bridge_option_msgpack_value_t *ret, c_bridge_box_error_t *err) {
    tarantool_tarantool_database_option_box_tuple_t tuple;
    if (!tarantool_tarantool_database_delete(
            (tarantool_tarantool_database_index_t *) index, key, &tuple, err)) {
        return false;
    }
    ret->is_some = tuple.is_some;
    if (!tuple.is_some) {
        return true;
    }
    bool ok = tarantool_tarantool_box_tuple_to_bytes(&tuple.val, &ret->val, err);
    tarantool_tarantool_box_tuple_release(&tuple.val);
    return ok;
}

bool exports_c_bridge_t_truncate(c_bridge_space_t *space, c_bridge_box_error_t *err) {
    return tarantool_tarantool_database_truncate((tarantool_tarantool_database_space_t *) space, err);
}

bool exports_c_bridge_t_new(c_bridge_msgpack_value_t *data, c_bridge_box_tuple_t *ret, c_bridge_box_error_t *err) {
    return tarantool_tarantool_box_tuple_new(data, ret, err);
}

void exports_c_bridge_t_retain(c_bridge_box_tuple_t *t) {
    tarantool_tarantool_box_tuple_retain(t);
}

void exports_c_bridge_t_release(c_bridge_box_tuple_t *t) {
    tarantool_tarantool_box_tuple_release(t);
}

uint32_t exports_c_bridge_t_field_count(c_bridge_box_tuple_t *t) {
    return tarantool_tarantool_box_tuple_field_count(t);
}

uint64_t exports_c_bridge_t_byte_size(c_bridge_box_tuple_t *t) {
    return tarantool_tarantool_box_tuple_byte_size(t);
}

bool exports_c_bridge_t_to_bytes(c_bridge_box_tuple_t *t, c_bridge_msgpack_value_t *ret, c_bridge_box_error_t *err) {
    return tarantool_tarantool_box_tuple_to_bytes(t, ret, err);
}

void exports_c_bridge_t_format(c_bridge_box_tuple_t *t, c_bridge_tuple_format_t *ret) {
    tarantool_tarantool_box_tuple_format(t, ret);
}

bool exports_c_bridge_t_field(c_bridge_box_tuple_t *t, uint32_t idx, c_bridge_option_tuple_field_t *ret, c_bridge_box_error_t *err) {
    tarantool_tarantool_box_tuple_option_tuple_field_t field;
    if (!tarantool_tarantool_box_tuple_field(t, idx, &field, err)) {
        return false;
    }
    ret->is_some = field.is_some;
    if (field.is_some) {
        ret->val = field.val;
    }
    return true;
}

bool exports_c_bridge_t_field_by_path(c_bridge_box_tuple_t *t, c_bridge_string_t *path, c_bridge_option_tuple_field_t *ret, c_bridge_box_error_t *err) {
    tarantool_tarantool_box_tuple_option_tuple_field_t field;
    if (!tarantool_tarantool_box_tuple_field_by_path(t, path, &field, err)) {
        return false;
    }
    ret->is_some = field.is_some;
    if (field.is_some) {
        ret->val = field.val;
    }
    return true;
}

bool exports_c_bridge_t_tuple_update(c_bridge_box_tuple_t *t, c_bridge_msgpack_value_t *expr, c_bridge_box_tuple_t *ret, c_bridge_box_error_t *err) {
    return tarantool_tarantool_box_tuple_update(t, expr, ret, err);
}

bool exports_c_bridge_t_tuple_upsert(c_bridge_box_tuple_t *t, c_bridge_msgpack_value_t *expr, c_bridge_box_tuple_t *ret, c_bridge_box_error_t *err) {
    return tarantool_tarantool_box_tuple_upsert(t, expr, ret, err);
}

bool exports_c_bridge_t_validate(c_bridge_box_tuple_t *t, c_bridge_tuple_format_t *format, c_bridge_box_error_t *err) {
    return tarantool_tarantool_box_tuple_validate(t, format, err);
}

int32_t exports_c_bridge_t_compare(c_bridge_key_def_t *key_def, c_bridge_box_tuple_t *left, c_bridge_box_tuple_t *right) {
    return tarantool_tarantool_box_tuple_compare(key_def, left, right);
}

bool exports_c_bridge_t_compare_with_key(c_bridge_box_tuple_t *tuple, c_bridge_msgpack_value_t *key, c_bridge_key_def_t *key_def, int32_t *ret, c_bridge_box_error_t *err) {
    return tarantool_tarantool_box_tuple_compare_with_key(tuple, key, key_def, ret, err);
}

bool exports_c_bridge_t_key_def_new(c_bridge_list_key_part_t *parts, c_bridge_key_def_t *ret, c_bridge_box_error_t *err) {
    return tarantool_tarantool_key_def_new(
        (tarantool_tarantool_key_def_list_key_part_t *)parts,
        ret,
        err);
}

void exports_c_bridge_t_tuple_format_default(c_bridge_tuple_format_t *ret) {
    tarantool_tarantool_tuple_format_default(ret);
}

static bool append_bytes(uint8_t *buffer, size_t capacity, size_t *offset, const uint8_t *data, size_t len) {
    if (len > capacity - *offset) {
        return false;
    }
    memcpy(buffer + *offset, data, len);
    *offset += len;
    return true;
}

static bool append_u32(uint8_t *buffer, size_t capacity, size_t *offset, uint32_t value) {
    if (value <= 0x7f) {
        uint8_t encoded = (uint8_t)value;
        return append_bytes(buffer, capacity, offset, &encoded, 1);
    }
    uint8_t encoded[5] = {
        0xce,
        (uint8_t)(value >> 24),
        (uint8_t)(value >> 16),
        (uint8_t)(value >> 8),
        (uint8_t)value,
    };
    return append_bytes(buffer, capacity, offset, encoded, sizeof(encoded));
}

static bool append_field(
    uint8_t *buffer,
    size_t capacity,
    size_t *offset,
    tarantool_tarantool_box_tuple_option_tuple_field_t *field) {
    if (!field->is_some) {
        return false;
    }
    return append_bytes(buffer, capacity, offset, field->val.ptr, field->val.len);
}

bool exports_c_bridge_t_iter_test_all(c_bridge_box_tuple_t *t, c_bridge_msgpack_value_t *ret, c_bridge_box_error_t *err) {
    tarantool_tarantool_box_tuple_own_iterator_t owned;
    if (!tarantool_tarantool_box_tuple_static_iterator_new(t, &owned, err)) {
        return false;
    }
    tarantool_tarantool_box_tuple_borrow_iterator_t iterator =
        tarantool_tarantool_box_tuple_borrow_iterator(owned);

    size_t capacity = (size_t)tarantool_tarantool_box_tuple_byte_size(t) * 3
        + (size_t)tarantool_tarantool_box_tuple_field_count(t) * 12 + 128;
    uint8_t *buffer = malloc(capacity);
    if (buffer == NULL) {
        tarantool_tarantool_box_tuple_iterator_drop_own(owned);
        return false;
    }

    size_t offset = 5;
    uint32_t item_count = 0;
    bool ok = true;

    for (;;) {
        uint32_t position = tarantool_tarantool_box_tuple_method_iterator_position(iterator);
        tarantool_tarantool_box_tuple_option_tuple_field_t field = {0};
        if (!tarantool_tarantool_box_tuple_method_iterator_next(iterator, &field, err)) {
            ok = false;
            break;
        }
        if (!field.is_some) {
            break;
        }
        uint8_t pair = 0x92;
        ok = append_bytes(buffer, capacity, &offset, &pair, 1)
            && append_u32(buffer, capacity, &offset, position)
            && append_field(buffer, capacity, &offset, &field);
        tarantool_tarantool_box_tuple_option_tuple_field_free(&field);
        if (!ok) {
            break;
        }
        item_count++;
    }

    if (ok) {
        tarantool_tarantool_box_tuple_method_iterator_rewind(iterator);
        uint32_t position = tarantool_tarantool_box_tuple_method_iterator_position(iterator);
        tarantool_tarantool_box_tuple_option_tuple_field_t field = {0};
        ok = tarantool_tarantool_box_tuple_method_iterator_next(iterator, &field, err);
        if (ok) {
            const uint8_t prefix[] = {0x93, 0xa6, 'r', 'e', 'w', 'i', 'n', 'd'};
            ok = append_bytes(buffer, capacity, &offset, prefix, sizeof(prefix))
                && append_u32(buffer, capacity, &offset, position)
                && append_field(buffer, capacity, &offset, &field);
            tarantool_tarantool_box_tuple_option_tuple_field_free(&field);
            if (ok) {
                item_count++;
            }
        }
    }

    if (ok) {
        tarantool_tarantool_box_tuple_option_tuple_field_t field = {0};
        ok = tarantool_tarantool_box_tuple_method_iterator_seek(iterator, 1, &field, err);
        if (ok) {
            uint32_t position = tarantool_tarantool_box_tuple_method_iterator_position(iterator);
            const uint8_t prefix[] = {0x93, 0xa4, 's', 'e', 'e', 'k'};
            ok = append_bytes(buffer, capacity, &offset, prefix, sizeof(prefix))
                && append_u32(buffer, capacity, &offset, position)
                && append_field(buffer, capacity, &offset, &field);
            tarantool_tarantool_box_tuple_option_tuple_field_free(&field);
            if (ok) {
                item_count++;
            }
        }
    }

    tarantool_tarantool_box_tuple_iterator_drop_own(owned);
    if (!ok) {
        free(buffer);
        return false;
    }

    buffer[0] = 0xdd;
    buffer[1] = (uint8_t)(item_count >> 24);
    buffer[2] = (uint8_t)(item_count >> 16);
    buffer[3] = (uint8_t)(item_count >> 8);
    buffer[4] = (uint8_t)item_count;
    ret->ptr = buffer;
    ret->len = offset;
    return true;
}
