#include "session.h"

void exports_session_t_current(session_session_t *ret) {
    tarantool_tarantool_session_current((tarantool_tarantool_session_session_t *) ret);
}

bool exports_session_t_broadcast(session_string_t *key, session_string_t *value, session_box_error_t *err) {
    return tarantool_tarantool_session_broadcast(key, value, err);
}

bool exports_session_t_iproto_send(session_session_t *session,
                                 session_msgpack_value_t *header,
                                 session_msgpack_value_t *maybe_body,
                                 session_box_error_t *err) {
    return tarantool_tarantool_session_iproto_send(session, header,
                                                   maybe_body, err);
}
