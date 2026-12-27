#include "sequence.h"

bool exports_sequence_t_sequence_by_name(sequence_string_t *name, sequence_option_sequence_t *ret, sequence_box_error_t *err) {
    tarantool_tarantool_sequence_option_sequence_t result;
    bool ok = tarantool_tarantool_sequence_sequence_by_name(name, &result, err);
    sequence_string_free(name);
    if (ok) {
        ret->is_some = result.is_some;
        if (result.is_some)
            ret->val = result.val;
    }
    return ok;
}

bool exports_sequence_t_info(sequence_sequence_t *seq, sequence_sequence_info_t *ret, sequence_box_error_t *err) {
    return tarantool_tarantool_sequence_info(seq, ret, err);
}

bool exports_sequence_t_sequence_for_space(sequence_space_t *sp, sequence_option_sequence_binding_t *ret, sequence_box_error_t *err) {
    tarantool_tarantool_sequence_option_sequence_binding_t result;
    bool ok = tarantool_tarantool_sequence_sequence_for_space(sp, &result, err);
    if (ok) {
        ret->is_some = result.is_some;
        if (result.is_some)
            ret->val = result.val;
    }
    return ok;
}

bool exports_sequence_t_next(sequence_sequence_t *seq, int64_t *ret, sequence_box_error_t *err) {
    return tarantool_tarantool_sequence_next((tarantool_tarantool_sequence_sequence_t *)seq, ret, (tarantool_tarantool_sequence_box_error_t *)err);
}

bool exports_sequence_t_current(sequence_sequence_t *seq, int64_t *ret, sequence_box_error_t *err) {
    return tarantool_tarantool_sequence_current((tarantool_tarantool_sequence_sequence_t *)seq, ret, (tarantool_tarantool_sequence_box_error_t *)err);
}

bool exports_sequence_t_set(sequence_sequence_t *seq, int64_t value, sequence_box_error_t *err) {
    return tarantool_tarantool_sequence_set((tarantool_tarantool_sequence_sequence_t *)seq, value, (tarantool_tarantool_sequence_box_error_t *)err);
}

bool exports_sequence_t_reset(sequence_sequence_t *seq, sequence_box_error_t *err) {
    return tarantool_tarantool_sequence_reset((tarantool_tarantool_sequence_sequence_t *)seq, (tarantool_tarantool_sequence_box_error_t *)err);
}
