#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

bool midnight_dimsum_dim(uint32_t width, uint32_t height, uint8_t *rgba, size_t len,
                         uint32_t background, uint32_t text, double brightness, bool redFilter);
