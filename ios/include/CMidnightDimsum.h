#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct {
    uint32_t background, text;
    double brightness;
    bool redFilter;
} DimsumOptions;

typedef struct {
    double gain, textZone, lightShare, level;
} DimsumInfo;

typedef struct {
    const uint8_t *data;
    size_t len;
    int32_t error;
} DimsumPNG;

DimsumPNG midnight_dimsum_image(const uint8_t *input, size_t len, DimsumOptions options);
void midnight_dimsum_free(DimsumPNG output);
bool midnight_dimsum_pixels(uint8_t *rgba, size_t len, uint32_t width, uint32_t height,
                            DimsumOptions options, DimsumInfo *info);
