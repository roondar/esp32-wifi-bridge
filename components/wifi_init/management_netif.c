/* Minimal ESP-NETIF adapter. Rust owns bridge policy, HTTP, MQTT and OTA. */
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include "esp_err.h"
#include "esp_netif.h"
#include "esp_netif_defaults.h"
#include "esp_ota_ops.h"
#include "esp_partition.h"
#include "freertos/FreeRTOS.h"
#include "freertos/queue.h"
#include "freertos/task.h"
#include "sdkconfig.h"

extern esp_err_t rustbridge_management_tx(void *buffer, size_t len);
static esp_netif_t *netif;
static QueueHandle_t rx_queue;
typedef struct { void *data; size_t len; } rx_frame_t;

static esp_err_t transmit(void *handle, void *data, size_t len) {
    (void)handle;
    return rustbridge_management_tx(data, len);
}
static void release_rx(void *handle, void *data) {
    (void)handle;
    free(data);
}
static void rx_task(void *arg) {
    (void)arg;
    rx_frame_t frame;
    for (;;) {
        if (xQueueReceive(rx_queue, &frame, portMAX_DELAY) == pdTRUE) {
            /* ESP-IDF 6.1.1 ethernetif_input consumes this buffer on success
             * and failure via driver_free_rx_buffer. */
            esp_netif_receive(netif, frame.data, frame.len, NULL);
        }
    }
}
esp_err_t rustbridge_netif_init(const uint8_t *mac, const uint8_t *ip,
                              const uint8_t *mask, const uint8_t *gateway) {
    if (netif != NULL) return ESP_ERR_INVALID_STATE;
    esp_err_t result = esp_netif_init();
    if (result != ESP_OK && result != ESP_ERR_INVALID_STATE) return result;
    esp_netif_ip_info_t info = {0};
    esp_netif_set_ip4_addr(&info.ip, ip[0], ip[1], ip[2], ip[3]);
    esp_netif_set_ip4_addr(&info.netmask, mask[0], mask[1], mask[2], mask[3]);
    esp_netif_set_ip4_addr(&info.gw, gateway[0], gateway[1], gateway[2], gateway[3]);
    esp_netif_inherent_config_t base = ESP_NETIF_INHERENT_DEFAULT_ETH();
    /* No DHCP client or IPv6 autoconfiguration on the printer's cloned MAC. */
    base.flags = (esp_netif_flags_t)0;
    base.if_key = "RB_MGMT";
    base.if_desc = "rustbridge management";
    base.ip_info = &info;
    memcpy(base.mac, mac, 6);
    esp_netif_driver_ifconfig_t driver = {
        .handle = &netif, .transmit = transmit, .driver_free_rx_buffer = release_rx,
    };
    esp_netif_config_t config = {
        .base = &base, .driver = &driver, .stack = ESP_NETIF_NETSTACK_DEFAULT_ETH,
    };
    rx_queue = xQueueCreate(4, sizeof(rx_frame_t));
    if (!rx_queue) return ESP_ERR_NO_MEM;
    netif = esp_netif_new(&config);
    if (!netif) {
        vQueueDelete(rx_queue); rx_queue = NULL; return ESP_ERR_NO_MEM;
    }
    if (xTaskCreate(rx_task, "rb_rx", 3072, NULL, 4, NULL) != pdPASS) {
        esp_netif_destroy(netif); netif = NULL;
        vQueueDelete(rx_queue); rx_queue = NULL; return ESP_ERR_NO_MEM;
    }
    esp_netif_action_start(netif, NULL, 0, NULL);
    return ESP_OK;
}
void rustbridge_netif_link(bool connected) {
    if (!netif) return;
    if (connected) {
        esp_netif_action_connected(netif, NULL, 0, NULL);
        esp_netif_set_default_netif(netif);
    } else {
        esp_netif_action_disconnected(netif, NULL, 0, NULL);
    }
}
/* Never block the Wi-Fi callback waiting for a TCP/IP or application task. */
void rustbridge_netif_enqueue(const void *buffer, size_t len) {
    if (!rx_queue || len < 14 || len > 1518) return;
    rx_frame_t frame = { .data = malloc(len), .len = len };
    if (!frame.data) return;
    memcpy(frame.data, buffer, len);
    if (xQueueSend(rx_queue, &frame, 0) != pdTRUE) free(frame.data);
}
bool rustbridge_ota_policy(void) {
#if defined(CONFIG_SECURE_SIGNED_ON_UPDATE) && CONFIG_SECURE_SIGNED_ON_UPDATE && defined(CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE) && CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE
    return true;
#else
    return false;
#endif
}
size_t rustbridge_ota_capacity(void) {
    const esp_partition_t *p = esp_ota_get_next_update_partition(NULL);
    return p ? p->size : 0;
}
bool rustbridge_ota_pending(void) {
    esp_ota_img_states_t state;
    return esp_ota_get_state_partition(esp_ota_get_running_partition(), &state) == ESP_OK &&
        state == ESP_OTA_IMG_PENDING_VERIFY;
}
