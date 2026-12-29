#include "pipe_txn.h"

#include <ctype.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static void reply(bool ok, const char *command, tarantool_tarantool_types_box_error_t *err) {
    if (!ok) {
        printf("error:%s\n", command);
        tarantool_tarantool_types_box_error_free(err);
    } else {
        for (; *command; command++) {
            putchar(tolower((unsigned char)*command));
        }
        putchar('\n');
    }
}

static void insert(int key) {
    if (key < 0 || key >= 128) {
        __builtin_trap();
    }

    tarantool_tarantool_types_box_error_t err;
    tarantool_tarantool_database_option_space_t space;
    pipe_txn_string_t name;
    pipe_txn_string_set(&name, "pipe_txn");
    if (!tarantool_tarantool_database_space_by_name(&name, &space, &err) || !space.is_some) {
        __builtin_trap();
    }
    // MessagePack array with one positive fixint.
    uint8_t data[] = {0x91, (uint8_t)key};
    tarantool_tarantool_database_msgpack_value_t value = {.ptr = data, .len = sizeof(data)};
    tarantool_tarantool_database_box_tuple_t tuple;
    bool ok = tarantool_tarantool_database_insert(&space.val, &value, &tuple, &err);
    if (ok) {
        tarantool_tarantool_box_tuple_release(&tuple);
    }
    reply(ok, "INSERT", &err);
}

static void get_many(uint32_t space_id) {
    tarantool_tarantool_types_index_t index = {.space_id = space_id, .id = 0};
    uint8_t data[] = {0x92, 0x91, 1, 0x91, 2}; // [[1], [2]]
    tarantool_tarantool_types_msgpack_value_t keys = {.ptr = data, .len = sizeof(data)};
    tarantool_tarantool_index_list_option_msgpack_value_t rows;
    tarantool_tarantool_types_box_error_t err;
    if (!tarantool_tarantool_index_get_many_bytes(&index, &keys, &rows, &err)) {
        printf("error:GET_MANY:%" PRIu32 "\n", err.code);
        tarantool_tarantool_types_box_error_free(&err);
        return;
    }
    for (size_t i = 0; i < rows.len; i++) {
        putchar(rows.ptr[i].is_some ? '1' : '0');
    }
    putchar('\n');
    tarantool_tarantool_index_list_option_msgpack_value_free(&rows);
}

static void busy(void) {
    // Stay on the CPU while the other guest is being canceled.
    struct timespec start, now;
    clock_gettime(CLOCK_MONOTONIC, &start);
    do {
        clock_gettime(CLOCK_MONOTONIC, &now);
    } while (now.tv_sec == start.tv_sec ||
             (now.tv_sec == start.tv_sec + 1 && now.tv_nsec < start.tv_nsec));
}

bool exports_wasi_cli_run_run(void) {
    char line[64];
    setvbuf(stdout, NULL, _IOLBF, 0);
    puts("ready");
    while (fgets(line, sizeof(line), stdin)) {
        line[strcspn(line, "\n")] = '\0';
        tarantool_tarantool_types_box_error_t err;
        if (!strcmp(line, "BEGIN")) {
            reply(tarantool_tarantool_transaction_begin(&err), line, &err);
        } else if (!strcmp(line, "COMMIT")) {
            reply(tarantool_tarantool_transaction_commit(&err), line, &err);
        } else if (!strcmp(line, "ROLLBACK")) {
            reply(tarantool_tarantool_transaction_rollback(&err), line, &err);
        } else if (!strcmp(line, "ID")) {
            uint64_t id;
            if (tarantool_tarantool_transaction_id(&id)) {
                printf("id=%" PRIu64 "\n", id);
            } else {
                puts("id=None");
            }
        } else if (!strcmp(line, "SPACE_LOOKUP")) {
            tarantool_tarantool_database_option_space_t space;
            pipe_txn_string_t name;
            pipe_txn_string_set(&name, "pipe_txn");
            if (tarantool_tarantool_database_space_by_name(&name, &space, &err)) {
                puts(space.is_some ? "space-found" : "space-missing");
            } else {
                printf("error:SPACE_LOOKUP:%" PRIu32 "\n", err.code);
                tarantool_tarantool_types_box_error_free(&err);
            }
        } else if (!strncmp(line, "INSERT ", 7)) {
            insert(atoi(line + 7));
        } else if (!strncmp(line, "GET_MANY ", 9)) {
            get_many(atoi(line + 9));
        } else if (!strcmp(line, "LOOP")) {
            puts("looping");
            for (;;) {}
        } else if (!strcmp(line, "BUSY")) {
            puts("busy");
            busy();
            puts("done");
        } else if (!strcmp(line, "SPAM")) {
            char data[8193];
            memset(data, 'x', sizeof(data) - 1);
            data[sizeof(data) - 1] = '\0';
            for (;;) {
                puts(data);
            }
        } else if (!strcmp(line, "FINISH")) {
            puts("finished");
            return true;
        } else {
            __builtin_trap();
        }
    }
    return true;
}
