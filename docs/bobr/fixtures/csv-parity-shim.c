/* Stands in for libbobr_ffi.so in csv-parity.sh: logs each block, passes it to the real library, can fail on purpose.
   BOBR_REAL_LIB: the real library, BOBR_CALL_LOG: the log, BOBR_FAIL_EVERY: calls 3, 6, ... fail when it is 3, 0 is never.
   Call 1 is the self-test of RustCsvEncoder. */
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>

typedef long long encode(void *, long, void *, void *, long, void *, void *, unsigned short *, long);

unsigned bobr_abi_version(void) {
    return 1;
}

long long bobr_csv_encode_block(void *chars, long chars_len, void *ends, void *flags, long cells,
                                void *settings, void *setting_ends, unsigned short *out, long out_len) {
    static int calls;
    static encode *real;
    int every = atoi(getenv("BOBR_FAIL_EVERY"));
    int fail = ++calls && every && calls % every == 0;
    if (!real) {
        real = (encode *) dlsym(dlopen(getenv("BOBR_REAL_LIB"), RTLD_NOW), "bobr_csv_encode_block");
    }
    long long result = fail ? -3 : real(chars, chars_len, ends, flags, cells, settings, setting_ends, out, out_len);
    FILE *log = fopen(getenv("BOBR_CALL_LOG"), "a");
    fprintf(log, "call %d cells %ld chars %ld result %lld\n", calls, cells, chars_len, result);
    fclose(log);
    return result;
}
