#include "screenshot.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>

#include "util/log.h"

static bool
dir_exists(const char *path) {
    struct stat st;
    return path && path[0] && stat(path, &st) == 0 && S_ISDIR(st.st_mode);
}

void
sc_screenshot_get_output_dir(char *buf, size_t buf_size) {
    if (!buf || !buf_size) {
        return;
    }

#ifdef _WIN32
    const char *home = getenv("USERPROFILE");
    char sep = '\\';
#else
    const char *home = getenv("HOME");
    char sep = '/';
#endif
    if (home && home[0]) {
        snprintf(buf, buf_size, "%s%cDesktop", home, sep);
        if (dir_exists(buf)) {
            return;
        }
        if (dir_exists(home)) {
            snprintf(buf, buf_size, "%s", home);
            return;
        }
    }
    snprintf(buf, buf_size, ".");
}

static bool
file_exists(const char *path) {
    struct stat st;
    return stat(path, &st) == 0;
}

static uint32_t
crc32_update(uint32_t crc, const uint8_t *data, size_t len) {
    crc ^= 0xFFFFFFFFu;
    for (size_t i = 0; i < len; ++i) {
        crc ^= data[i];
        for (int b = 0; b < 8; ++b) {
            uint32_t mask = (uint32_t) (-(int32_t) (crc & 1u));
            crc = (crc >> 1) ^ (0xEDB88320u & mask);
        }
    }
    return crc ^ 0xFFFFFFFFu;
}

static void
put_be32(uint8_t *out, uint32_t v) {
    out[0] = (uint8_t) ((v >> 24) & 0xFFu);
    out[1] = (uint8_t) ((v >> 16) & 0xFFu);
    out[2] = (uint8_t) ((v >> 8) & 0xFFu);
    out[3] = (uint8_t) (v & 0xFFu);
}

static bool
write_chunk_header(FILE *fp, const char type[4], uint32_t length, uint32_t *crc) {
    uint8_t len_be[4];
    put_be32(len_be, length);
    if (fwrite(len_be, 1, 4, fp) != 4 || fwrite(type, 1, 4, fp) != 4) {
        return false;
    }
    *crc = crc32_update(0u, (const uint8_t *) type, 4);
    return true;
}

static bool
write_chunk_data(FILE *fp, const uint8_t *data, size_t len, uint32_t *crc) {
    if (len && fwrite(data, 1, len, fp) != len) {
        return false;
    }
    *crc = crc32_update(*crc, data, len);
    return true;
}

static bool
write_chunk_footer(FILE *fp, uint32_t crc) {
    uint8_t crc_be[4];
    put_be32(crc_be, crc);
    return fwrite(crc_be, 1, 4, fp) == 4;
}

static void
adler32_update(uint32_t *s1, uint32_t *s2, const uint8_t *data, size_t len) {
    for (size_t i = 0; i < len; ++i) {
        *s1 = (*s1 + data[i]) % 65521u;
        *s2 = (*s2 + *s1) % 65521u;
    }
}

static bool
write_png_rgba(const char *path, const uint8_t *pixels, int width, int height,
               int pitch) {
    FILE *fp = fopen(path, "wb");
    if (!fp) {
        return false;
    }

    bool ok = false;
    static const uint8_t PNG_SIG[8] = {
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A,
    };
    if (fwrite(PNG_SIG, 1, sizeof(PNG_SIG), fp) != sizeof(PNG_SIG)) {
        goto end;
    }

    // IHDR
    uint8_t ihdr[13];
    put_be32(ihdr, (uint32_t) width);
    put_be32(ihdr + 4, (uint32_t) height);
    ihdr[8] = 8;  // bit depth
    ihdr[9] = 6;  // RGBA
    ihdr[10] = 0; // compression
    ihdr[11] = 0; // filter
    ihdr[12] = 0; // interlace
    uint32_t crc = 0;
    if (!write_chunk_header(fp, "IHDR", 13, &crc)
            || !write_chunk_data(fp, ihdr, sizeof(ihdr), &crc)
            || !write_chunk_footer(fp, crc)) {
        goto end;
    }

    // Stored DEFLATE IDAT (filter byte 0 + RGBA row bytes)
    size_t row_bytes = (size_t) width * 4u;
    size_t scanline_bytes = 1u + row_bytes;
    size_t raw_total = (size_t) height * scanline_bytes;
    size_t num_blocks = (raw_total + 65534u) / 65535u;
    if (!num_blocks) {
        num_blocks = 1;
    }
    uint64_t idat_size64 = 2u + (uint64_t) num_blocks * 5u + raw_total + 4u;
    if (idat_size64 > 0xFFFFFFFFu) {
        goto end;
    }

    if (!write_chunk_header(fp, "IDAT", (uint32_t) idat_size64, &crc)) {
        goto end;
    }

    uint8_t zlib_hdr[2] = { 0x78, 0x01 };
    if (!write_chunk_data(fp, zlib_hdr, 2, &crc)) {
        goto end;
    }

    uint32_t s1 = 1u;
    uint32_t s2 = 0u;
    size_t block_rem = 0;
    size_t raw_written = 0;

    for (int y = 0; y < height; ++y) {
        const uint8_t *row = pixels + (size_t) y * (size_t) pitch;
        uint8_t filter_byte = 0;

        for (int pass = 0; pass < 2; ++pass) {
            const uint8_t *src = (pass == 0) ? &filter_byte : row;
            size_t len = (pass == 0) ? 1u : row_bytes;
            size_t off = 0;

            while (off < len) {
                if (block_rem == 0) {
                    size_t left = raw_total - raw_written;
                    size_t chunk_len = left > 65535u ? 65535u : left;
                    uint8_t bfinal = (chunk_len == left) ? 1u : 0u;
                    uint16_t ulen = (uint16_t) chunk_len;
                    uint16_t nlen = (uint16_t) (~ulen);
                    uint8_t bhdr[5] = {
                        bfinal,
                        (uint8_t) (ulen & 0xFFu),
                        (uint8_t) ((ulen >> 8) & 0xFFu),
                        (uint8_t) (nlen & 0xFFu),
                        (uint8_t) ((nlen >> 8) & 0xFFu),
                    };
                    if (!write_chunk_data(fp, bhdr, 5, &crc)) {
                        goto end;
                    }
                    block_rem = chunk_len;
                }

                size_t take = len - off;
                if (take > block_rem) {
                    take = block_rem;
                }
                if (!write_chunk_data(fp, src + off, take, &crc)) {
                    goto end;
                }
                adler32_update(&s1, &s2, src + off, take);
                off += take;
                block_rem -= take;
                raw_written += take;
            }
        }
    }

    uint32_t adler = (s2 << 16) | s1;
    uint8_t adler_be[4];
    put_be32(adler_be, adler);
    if (!write_chunk_data(fp, adler_be, 4, &crc)
            || !write_chunk_footer(fp, crc)) {
        goto end;
    }

    // IEND
    if (!write_chunk_header(fp, "IEND", 0, &crc)
            || !write_chunk_footer(fp, crc)) {
        goto end;
    }

    ok = true;

end:
    fclose(fp);
    return ok;
}

bool
sc_screenshot_capture(SDL_Renderer *renderer, const SDL_FRect *video_rect,
                      char *saved_name, size_t saved_name_size) {
    if (!renderer || !video_rect || video_rect->w < 1.0f || video_rect->h < 1.0f) {
        return false;
    }

    SDL_Rect crop = {
        .x = (int) video_rect->x,
        .y = (int) video_rect->y,
        .w = (int) video_rect->w,
        .h = (int) video_rect->h,
    };

    SDL_Surface *raw = SDL_RenderReadPixels(renderer, &crop);
    if (!raw) {
        LOGE("Screenshot SDL_RenderReadPixels failed: %s", SDL_GetError());
        return false;
    }

    SDL_Surface *rgba = SDL_ConvertSurface(raw, SDL_PIXELFORMAT_RGBA32);
    SDL_DestroySurface(raw);
    if (!rgba) {
        LOGE("Screenshot SDL_ConvertSurface failed: %s", SDL_GetError());
        return false;
    }

    char out_dir[512];
    sc_screenshot_get_output_dir(out_dir, sizeof(out_dir));
#ifdef _WIN32
    char sep = '\\';
#else
    char sep = '/';
#endif

    time_t now = time(NULL);
    const struct tm *tm_ptr = localtime(&now);
    struct tm tm_now;
    if (tm_ptr) {
        tm_now = *tm_ptr;
    } else {
        memset(&tm_now, 0, sizeof(tm_now));
    }

    char base[64];
    strftime(base, sizeof(base), "scrcpy-%Y%m%d-%H%M%S", &tm_now);

    char path[640];
    char name[96];
    snprintf(name, sizeof(name), "%s.png", base);
    snprintf(path, sizeof(path), "%s%c%s", out_dir, sep, name);
    for (int i = 2; i < 100 && file_exists(path); ++i) {
        snprintf(name, sizeof(name), "%s-%d.png", base, i);
        snprintf(path, sizeof(path), "%s%c%s", out_dir, sep, name);
    }

    bool ok = write_png_rgba(path, (const uint8_t *) rgba->pixels,
                             rgba->w, rgba->h, rgba->pitch);
    SDL_DestroySurface(rgba);

    if (!ok) {
        LOGE("Could not write screenshot to %s", path);
        return false;
    }

    LOGI("Screenshot saved to %s", path);
    if (saved_name && saved_name_size) {
        snprintf(saved_name, saved_name_size, "%s", name);
    }
    return true;
}
