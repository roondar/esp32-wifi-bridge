#include <stddef.h>
#include <stdint.h>
#include "bootloader_random.h"
#include "esp_random.h"

/* Called only at early boot, before Wi-Fi, ADC or I2S are initialized.
 * The SAR entropy source must be disabled before starting the radio. */
void rustbridge_boot_random(uint8_t *buffer, size_t len) {
    bootloader_random_enable();
    esp_fill_random(buffer, len);
    bootloader_random_disable();
}
