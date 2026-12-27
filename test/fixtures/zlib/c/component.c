#include "zlib.h"

void exports_zlib_t_compress(zlib_list_u8_t *data, uint32_t level, zlib_list_u8_t *ret) {
    docs_adder_zlib_compress(data, level, ret);
    zlib_list_u8_free(data);
}

void exports_zlib_t_decompress(zlib_list_u8_t *data, zlib_list_u8_t *ret) {
    docs_adder_zlib_decompress(data, ret);
    zlib_list_u8_free(data);
}

uint32_t exports_zlib_t_crc32(zlib_list_u8_t *data) {
    uint32_t sum = docs_adder_zlib_crc32(data);
    zlib_list_u8_free(data);
    return sum;
}

uint32_t exports_zlib_t_adler32(zlib_list_u8_t *data) {
    uint32_t sum = docs_adder_zlib_adler32(data);
    zlib_list_u8_free(data);
    return sum;
}
