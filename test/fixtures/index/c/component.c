#include "index.h"
#include <stdio.h>
#include <stdlib.h>

static bool tuple_to_msgpack(tarantool_tarantool_index_option_box_tuple_t *tuple,
                             index_option_msgpack_value_t *ret,
                             index_box_error_t *err) {
    if (!tuple->is_some) {
        ret->is_some = false;
        return true;
    }

    ret->is_some = true;
    bool ok = tarantool_tarantool_box_tuple_to_bytes(&tuple->val,
                                                      &ret->val,
                                                      err);
    tarantool_tarantool_box_tuple_release(&tuple->val);
    return ok;
}

bool exports_index_t_len(index_index_t *index,
                         uint64_t *ret,
                         index_box_error_t *err) {
    return tarantool_tarantool_index_tuple_count(index, ret, err);
}

bool exports_index_t_bsize(index_index_t *index,
                           uint64_t *ret,
                           index_box_error_t *err) {
    return tarantool_tarantool_index_memory_size(index, ret, err);
}

bool exports_index_t_random(index_index_t *index,
                            uint32_t rnd,
                            index_option_msgpack_value_t *ret,
                            index_box_error_t *err) {
    tarantool_tarantool_index_option_box_tuple_t tuple;
    if (!tarantool_tarantool_index_random(index, rnd, &tuple, err)) {
        return false;
    }
    return tuple_to_msgpack(&tuple, ret, err);
}

bool exports_index_t_get(index_index_t *index,
                         index_msgpack_value_t *key,
                         index_option_msgpack_value_t *ret,
                         index_box_error_t *err) {
    tarantool_tarantool_index_option_box_tuple_t tuple;
    if (!tarantool_tarantool_index_get(index, key, &tuple, err)) {
        return false;
    }
    return tuple_to_msgpack(&tuple, ret, err);
}

bool exports_index_t_get_bytes(index_index_t *index,
                               index_msgpack_value_t *key,
                               index_option_msgpack_value_t *ret,
                               index_box_error_t *err) {
    tarantool_tarantool_index_option_msgpack_value_t bytes;
    bool ok = tarantool_tarantool_index_get_bytes(index, key, &bytes, err);
    index_msgpack_value_free(key);
    if (!ok) {
        return false;
    }
    ret->is_some = bytes.is_some;
    if (bytes.is_some) {
        ret->val = bytes.val;
    }
    return true;
}

bool exports_index_t_get_many_bytes(index_index_t *index,
                                    index_msgpack_value_t *keys,
                                    index_list_option_msgpack_value_t *ret,
                                    index_box_error_t *err) {
    tarantool_tarantool_index_list_option_msgpack_value_t rows;
    bool ok = tarantool_tarantool_index_get_many_bytes(index, keys, &rows, err);
    index_msgpack_value_free(keys);
    if (!ok) {
        return false;
    }
    // The generated import and export use distinct option types. Transfer
    // the tuple buffers to the result for the post-return hook to release.
    ret->len = rows.len;
    ret->ptr = rows.len ? calloc(rows.len, sizeof(*ret->ptr)) : NULL;
    for (size_t i = 0; i < rows.len; i++) {
        if (rows.ptr[i].is_some) {
            ret->ptr[i].is_some = true;
            ret->ptr[i].val = rows.ptr[i].val;
            rows.ptr[i].is_some = false;
        }
    }
    tarantool_tarantool_index_list_option_msgpack_value_free(&rows);
    return true;
}

bool exports_index_t_min(index_index_t *index,
                         index_msgpack_value_t *key,
                         index_option_msgpack_value_t *ret,
                         index_box_error_t *err) {
    tarantool_tarantool_index_option_box_tuple_t tuple;
    if (!tarantool_tarantool_index_min(index, key, &tuple, err)) {
        return false;
    }
    return tuple_to_msgpack(&tuple, ret, err);
}

bool exports_index_t_max(index_index_t *index,
                         index_msgpack_value_t *key,
                         index_option_msgpack_value_t *ret,
                         index_box_error_t *err) {
    tarantool_tarantool_index_option_box_tuple_t tuple;
    if (!tarantool_tarantool_index_max(index, key, &tuple, err)) {
        return false;
    }
    return tuple_to_msgpack(&tuple, ret, err);
}

bool exports_index_t_count(index_index_t *index,
                           index_iterator_type_t iter_type,
                           index_msgpack_value_t *key,
                           uint64_t *ret,
                           index_box_error_t *err) {
    return tarantool_tarantool_index_count(index, iter_type, key, ret, err);
}

// The pipe transaction suite also runs this scan with an injected Vinyl error.
static bool print_rows(tarantool_tarantool_index_borrow_iterator_t iter, index_box_error_t *err) {
    for (;;) {
        tarantool_tarantool_index_option_box_tuple_t next;
        if (!tarantool_tarantool_index_method_iterator_next(iter, &next, err)) {
            return false;
        }
        if (!next.is_some) {
            return true;
        }

        index_msgpack_value_t bytes;
        bool ok = tarantool_tarantool_box_tuple_to_bytes(&next.val, &bytes, err);
        tarantool_tarantool_box_tuple_release(&next.val);
        if (!ok) {
            return false;
        }
        index_string_t json;
        ok = tarantool_tarantool_msgpack_to_json(&bytes, &json, err);
        index_msgpack_value_free(&bytes);
        if (!ok) {
            return false;
        }
        printf("%.*s\n", (int)json.len, json.ptr);
        index_string_free(&json);
    }
}

bool exports_wasi_cli_run_run(void) {
    index_box_error_t err;
    index_string_t name;
    tarantool_tarantool_database_option_space_t space;
    index_string_set(&name, "tester");
    if (!tarantool_tarantool_database_space_by_name(&name, &space, &err) || !space.is_some) {
        return false;
    }
    tarantool_tarantool_database_option_index_t index;
    index_string_set(&name, "primary");
    if (!tarantool_tarantool_database_index_by_name(&space.val, &name, &index, &err) || !index.is_some) {
        return false;
    }
    uint8_t empty_array = 0x90;
    index_msgpack_value_t key = {.ptr = &empty_array, .len = 1};
    tarantool_tarantool_index_own_iterator_t owned;
    if (!tarantool_tarantool_index_static_iterator_new(&index.val,
            TARANTOOL_TARANTOOL_TYPES_ITERATOR_TYPE_ALL, &key, &owned, &err)) {
        return false;
    }

    if (!print_rows(tarantool_tarantool_index_borrow_iterator(owned), &err)) {
        printf("%.*s\n", (int)err.message.len, err.message.ptr);
        index_box_error_free(&err);
    }
    tarantool_tarantool_index_iterator_drop_own(owned);
    fflush(stdout);
    return true;
}
