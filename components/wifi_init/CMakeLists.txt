idf_component_register(SRCS "wifi_init.c" "management_netif.c" "setup_random.c" PRIV_REQUIRES esp_wifi esp_netif app_update bootloader_support esp_hw_support)
