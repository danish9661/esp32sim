// SPDX-License-Identifier: MIT
// Classic-ESP32 BLE TX-power fixture: a Bluedroid BLE-only broadcaster that
// exercises the legacy esp_ble_tx_power_set/esp_ble_tx_power_get APIs (the
// classic ESP32 header in IDF v5.5.4 has no enhanced variants) and prints
// every result and readback as a deterministic `txpwr-classic:` line, then
// advertises forever (100 ms interval). Nothing here asserts on a TX-power
// result: the lines record what the controller answered, so the same
// firmware is the check for the emulator's virtual controller (there is no
// classic full mode). Expected values follow IDF v5.5.4
// components/bt/controller/esp32/bt.c, whose esp_ble_tx_power_set maps every
// ble_txpwr_set failure to ESP_ERR_INVALID_ARG (0x102), and
// components/bt/include/esp32/include/esp_bt.h (levels 0..7, P3 == 5 the
// untouched default for every type).
#include <assert.h>
#include <stdio.h>
#include "esp_bt.h"
#include "esp_bt_main.h"
#include "esp_gap_ble_api.h"
#include "nvs_flash.h"

// 99 is outside esp_ble_power_type_t (0..11) on the classic ESP32.
#define BAD_TYPE 99
// One past ESP_PWR_LVL_P9 (7) on the classic ESP32.
#define BAD_LEVEL ((esp_power_level_t)8)

// Raw advertising data: flags, complete 16-bit Battery Service UUID and
// complete local name. (esp_ble_gap_config_adv_data rejects a 2-byte
// service_uuid_len: IDF v5.5.4 esp_gap_ble_api.c requires it to be a
// multiple of 16, so a lone 16-bit UUID cannot go through that API.)
static const uint8_t adv_raw_data[] = {2, 1, 6, 3, 3, 0x0f, 0x18,
                                       9, 9, 'e', 's', 'p', '3', '2', 's', 'i', 'm'};

static esp_ble_adv_params_t adv_params = {
    .adv_int_min = ESP_BLE_GAP_ADV_ITVL_MS(100),
    .adv_int_max = ESP_BLE_GAP_ADV_ITVL_MS(100),
    .adv_type = ADV_TYPE_IND,
    .own_addr_type = BLE_ADDR_TYPE_PUBLIC,
    .channel_map = ADV_CHNL_ALL,
    .adv_filter_policy = ADV_FILTER_ALLOW_SCAN_ANY_CON_ANY,
};

static void probe(void)
{
    esp_err_t rc;
    printf("txpwr-classic: begin controller_status=%d\n", (int)esp_bt_controller_get_status());
    printf("txpwr-classic: initial get_default=%d get_adv=%d get_scan=%d get_conn0=%d\n",
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_DEFAULT),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_ADV),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_SCAN),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_CONN_HDL0));

    rc = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_DEFAULT, ESP_PWR_LVL_N0);
    printf("txpwr-classic: legacy set_default=N0 rc=%d get_default=%d get_adv=%d get_scan=%d get_conn0=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_DEFAULT),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_ADV),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_SCAN),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_CONN_HDL0));

    rc = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_ADV, ESP_PWR_LVL_N12);
    printf("txpwr-classic: legacy set_adv=N12 rc=%d get_adv=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_ADV));

    rc = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_ADV, ESP_PWR_LVL_P9);
    printf("txpwr-classic: legacy set_adv=P9 rc=%d get_adv=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_ADV));

    rc = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_ADV, ESP_PWR_LVL_P3);
    printf("txpwr-classic: legacy set_adv=P3 rc=%d get_adv=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_ADV));

    rc = esp_ble_tx_power_set((esp_ble_power_type_t)BAD_TYPE, ESP_PWR_LVL_P3);
    printf("txpwr-classic: legacy set_bad_type rc=%d get_bad_type=%d\n", (int)rc,
           (int)esp_ble_tx_power_get((esp_ble_power_type_t)BAD_TYPE));

    rc = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_ADV, BAD_LEVEL);
    printf("txpwr-classic: legacy set_adv_bad_level8 rc=%d get_adv=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_ADV));

    rc = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_ADV, (esp_power_level_t)-1);
    printf("txpwr-classic: legacy set_adv_bad_level_neg1 rc=%d get_adv=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_ADV));

    rc = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_CONN_HDL0, ESP_PWR_LVL_P3);
    printf("txpwr-classic: legacy set_conn0=P3 rc=%d get_conn0=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_CONN_HDL0));

    printf("txpwr-classic: end controller_status=%d\n", (int)esp_bt_controller_get_status());
}

static void gap_handler(esp_gap_ble_cb_event_t event, esp_ble_gap_cb_param_t *param)
{
    switch (event) {
    case ESP_GAP_BLE_ADV_DATA_RAW_SET_COMPLETE_EVT:
        assert(esp_ble_gap_start_advertising(&adv_params) == ESP_OK);
        break;
    case ESP_GAP_BLE_ADV_START_COMPLETE_EVT:
        if (param->adv_start_cmpl.status == ESP_BT_STATUS_SUCCESS) {
            puts("txpwr-classic: advertising name=esp32sim service=180f interval_units=160 channels=37,38,39");
        }
        break;
    default:
        break;
    }
}

void app_main(void)
{
    // Read before the controller exists; must not crash (a pre-init *set* is
    // not probed: its behaviour in the classic controller library is not
    // recorded anywhere, as in examples/ble-tx-power).
    printf("txpwr-classic: pre-init get_default=%d get_adv=%d\n",
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_DEFAULT),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_ADV));
    ESP_ERROR_CHECK(nvs_flash_init());
    esp_bt_controller_config_t bt_cfg = BT_CONTROLLER_INIT_CONFIG_DEFAULT();
    ESP_ERROR_CHECK(esp_bt_controller_init(&bt_cfg));
    ESP_ERROR_CHECK(esp_bt_controller_enable(ESP_BT_MODE_BLE));
    ESP_ERROR_CHECK(esp_bluedroid_init());
    ESP_ERROR_CHECK(esp_bluedroid_enable());
    ESP_ERROR_CHECK(esp_ble_gap_register_callback(gap_handler));
    ESP_ERROR_CHECK(esp_ble_gap_set_device_name("esp32sim"));
    probe();
    ESP_ERROR_CHECK(esp_ble_gap_config_adv_data_raw((uint8_t *)adv_raw_data, sizeof(adv_raw_data)));
}
