#include "bindings/callback_command.h"

#include <string.h>

static bool use_transaction(void) {
    callback_command_list_string_t args;
    wasi_cli_environment_get_arguments(&args);
    const char mode[] = "transaction";
    bool in_txn = args.len == 1 && args.ptr[0].len == sizeof(mode) - 1 &&
        memcmp(args.ptr[0].ptr, mode, sizeof(mode) - 1) == 0;
    callback_command_list_string_free(&args);
    return in_txn;
}

static bool invoke(void) {
    callback_command_string_t name;
    callback_command_string_set(&name, "command-handler");
    docs_adder_lua_callback_own_handler_t handler;
    callback_command_string_t err;
    if (!docs_adder_lua_callback_open(&name, &handler, &err)) {
        callback_command_string_free(&err);
        return false;
    }

    uint8_t request[] = {0x91, 0x01}; // MessagePack [1]
    callback_command_list_u8_t payload = {request, sizeof(request)};
    callback_command_list_u8_t response;
    bool ok = docs_adder_lua_callback_method_handler_call(
        docs_adder_lua_callback_borrow_handler(handler), &payload, &response, &err);
    docs_adder_lua_callback_handler_drop_own(handler);
    if (!ok) {
        callback_command_string_free(&err);
        return false;
    }

    bool accepted = response.len == 1 && response.ptr[0] == 0xc3; // MessagePack true
    callback_command_list_u8_free(&response);
    return accepted;
}

bool exports_wasi_cli_run_run(void) {
    if (!use_transaction()) {
        return invoke();
    }

    tarantool_tarantool_transaction_box_error_t err;
    if (!tarantool_tarantool_transaction_begin(&err)) {
        tarantool_tarantool_transaction_box_error_free(&err);
        return false;
    }

    bool ok = invoke();
    if (!tarantool_tarantool_transaction_rollback(&err)) {
        tarantool_tarantool_transaction_box_error_free(&err);
        return false;
    }
    return ok;
}
