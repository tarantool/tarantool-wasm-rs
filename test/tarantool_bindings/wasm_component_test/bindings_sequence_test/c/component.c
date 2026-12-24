#include "bindings/adder.h"

bool exports_adder_t_sequence_by_name(adder_string_t *name, adder_option_sequence_t *ret, adder_box_error_t *err) {
    tarantool_tarantool_sequence_option_sequence_t result;
    bool ok = tarantool_tarantool_sequence_sequence_by_name(name, &result, err);
    adder_string_free(name);
    if (ok) {
        ret->is_some = result.is_some;
        if (result.is_some)
            ret->val = result.val;
    }
    return ok;
}

bool exports_adder_t_info(adder_sequence_t *seq, adder_sequence_info_t *ret, adder_box_error_t *err) {
    return tarantool_tarantool_sequence_info(seq, ret, err);
}

bool exports_adder_t_sequence_for_space(adder_space_t *sp, adder_option_sequence_binding_t *ret, adder_box_error_t *err) {
    tarantool_tarantool_sequence_option_sequence_binding_t result;
    bool ok = tarantool_tarantool_sequence_sequence_for_space(sp, &result, err);
    if (ok) {
        ret->is_some = result.is_some;
        if (result.is_some)
            ret->val = result.val;
    }
    return ok;
}

bool exports_adder_t_next(adder_sequence_t *seq, int64_t *ret, adder_box_error_t *err) {
    return tarantool_tarantool_sequence_next((tarantool_tarantool_sequence_sequence_t *)seq, ret, (tarantool_tarantool_sequence_box_error_t *)err);
}

bool exports_adder_t_current(adder_sequence_t *seq, int64_t *ret, adder_box_error_t *err) {
    return tarantool_tarantool_sequence_current((tarantool_tarantool_sequence_sequence_t *)seq, ret, (tarantool_tarantool_sequence_box_error_t *)err);
}

bool exports_adder_t_set(adder_sequence_t *seq, int64_t value, adder_box_error_t *err) {
    return tarantool_tarantool_sequence_set((tarantool_tarantool_sequence_sequence_t *)seq, value, (tarantool_tarantool_sequence_box_error_t *)err);
}

bool exports_adder_t_reset(adder_sequence_t *seq, adder_box_error_t *err) {
    return tarantool_tarantool_sequence_reset((tarantool_tarantool_sequence_sequence_t *)seq, (tarantool_tarantool_sequence_box_error_t *)err);
}
