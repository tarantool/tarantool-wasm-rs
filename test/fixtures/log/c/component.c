#include "log.h"

void exports_log_t_say(log_log_level_t level,
                       log_string_t *message,
                       log_log_context_t *context) {
    tarantool_tarantool_log_write(level, message, context);
}
