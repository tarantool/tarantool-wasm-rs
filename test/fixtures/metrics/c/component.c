#include "metrics.h"

#include <stdio.h>
#include <unistd.h>

bool exports_wasi_cli_run_run(void) {
    printf("%f\n", tarantool_tarantool_metrics_uptime());
    sleep(1);
    printf("%f\n", tarantool_tarantool_metrics_uptime());
    fflush(stdout);
    return true;
}
