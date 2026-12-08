// SPDX-License-Identifier: MIT
// BLE TX-power fixture: exercises esp_ble_tx_power_set/get and the enhanced
// variants on a NimBLE broadcaster and prints every result and readback as a
// deterministic `txpwr:` line, then advertises forever (100 ms interval).
// Nothing here asserts on a TX-power result: the point is to record what the
// controller (real guest controller, or the emulator's virtual one) answered.
#include <assert.h>
#include <stdio.h>
#include "esp_bt.h"
#include "nvs_flash.h"
#include "nimble/nimble_port.h"
#include "nimble/nimble_port_freertos.h"
#include "host/ble_hs.h"

// 99 is outside esp_ble_power_type_t (0..11) and outside
// esp_ble_enhanced_power_type_t (0..4) on every chip this builds for.
#define BAD_TYPE 99
// One past ESP_PWR_LVL_P20 (15) on ESP32-C3/S3/C6.
#define BAD_LEVEL ((esp_power_level_t)16)

static void probe(void)
{
    esp_err_t rc;
    printf("txpwr: begin controller_status=%d\n", (int)esp_bt_controller_get_status());
    printf("txpwr: initial get_default=%d get_adv=%d get_scan=%d get_conn0=%d\n",
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_DEFAULT),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_ADV),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_SCAN),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_CONN_HDL0));

    rc = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_ADV, ESP_PWR_LVL_P9);
    printf("txpwr: legacy set_adv=P9 rc=%d get_adv=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_ADV));

    rc = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_DEFAULT, ESP_PWR_LVL_N0);
    printf("txpwr: legacy set_default=N0 rc=%d get_default=%d get_scan=%d get_conn0=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_DEFAULT),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_SCAN),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_CONN_HDL0));

    rc = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_SCAN, ESP_PWR_LVL_P6);
    printf("txpwr: legacy set_scan=P6 rc=%d get_scan=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_SCAN));

    rc = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_CONN_HDL0, ESP_PWR_LVL_P12);
    printf("txpwr: legacy set_conn0=P12 rc=%d get_conn0=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_CONN_HDL0));

    rc = esp_ble_tx_power_set((esp_ble_power_type_t)BAD_TYPE, ESP_PWR_LVL_P9);
    printf("txpwr: legacy set_bad_type rc=%d get_bad_type=%d\n", (int)rc,
           (int)esp_ble_tx_power_get((esp_ble_power_type_t)BAD_TYPE));

    rc = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_ADV, BAD_LEVEL);
    printf("txpwr: legacy set_adv_bad_level rc=%d get_adv=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_ADV));

    rc = esp_ble_tx_power_set_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_ADV, 0, ESP_PWR_LVL_P12);
    printf("txpwr: enh set_adv0=P12 rc=%d get_adv0=%d get_adv1=%d get_legacy_adv=%d\n", (int)rc,
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_ADV, 0),
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_ADV, 1),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_ADV));

    rc = esp_ble_tx_power_set_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_DEFAULT, 0, ESP_PWR_LVL_N3);
    printf("txpwr: enh set_default=N3 rc=%d get_default=%d get_legacy_default=%d\n", (int)rc,
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_DEFAULT, 0),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_DEFAULT));

    rc = esp_ble_tx_power_set_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_SCAN, 0, ESP_PWR_LVL_P9);
    printf("txpwr: enh set_scan=P9 rc=%d get_scan=%d get_legacy_scan=%d get_init=%d\n", (int)rc,
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_SCAN, 0),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_SCAN),
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_INIT, 0));

    rc = esp_ble_tx_power_set_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_INIT, 0, ESP_PWR_LVL_N6);
    printf("txpwr: enh set_init=N6 rc=%d get_init=%d get_scan=%d\n", (int)rc,
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_INIT, 0),
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_SCAN, 0));

    rc = esp_ble_tx_power_set_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, 0, ESP_PWR_LVL_P6);
    printf("txpwr: enh set_conn0=P6 rc=%d get_conn0=%d get_legacy_conn0=%d\n", (int)rc,
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, 0),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_CONN_HDL0));

    rc = esp_ble_tx_power_set_enhanced((esp_ble_enhanced_power_type_t)BAD_TYPE, 0, ESP_PWR_LVL_P9);
    printf("txpwr: enh set_bad_type rc=%d get_bad_type=%d\n", (int)rc,
           (int)esp_ble_tx_power_get_enhanced((esp_ble_enhanced_power_type_t)BAD_TYPE, 0));

    rc = esp_ble_tx_power_set_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_ADV, 0, BAD_LEVEL);
    printf("txpwr: enh set_adv0_bad_level rc=%d get_adv0=%d\n", (int)rc,
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_ADV, 0));

    printf("txpwr: end controller_status=%d\n", (int)esp_bt_controller_get_status());
}

static void advertise(void)
{
    uint8_t address_type;
    assert(ble_hs_id_infer_auto(0, &address_type) == 0);
    // Flags, complete 16-bit Battery Service UUID and complete local name.
    const uint8_t data[] = {2, 1, 6, 3, 3, 0x0f, 0x18,
                            9, 9, 'e', 's', 'p', '3', '2', 's', 'i', 'm'};
    assert(ble_gap_adv_set_data(data, sizeof(data)) == 0);
    const struct ble_gap_adv_params params = {
        .conn_mode = BLE_GAP_CONN_MODE_NON,
        .disc_mode = BLE_GAP_DISC_MODE_GEN,
        .itvl_min = 0xa0, .itvl_max = 0xa0,
        .channel_map = 7,
    };
    probe();
    assert(ble_gap_adv_start(address_type, NULL, BLE_HS_FOREVER, &params, NULL, NULL) == 0);
    puts("txpwr: advertising name=esp32sim service=180f interval_units=160 channels=37,38,39");
}

static void host(void *arg)
{
    (void)arg;
    nimble_port_run();
    nimble_port_freertos_deinit();
}

void app_main(void)
{
    // Read before the controller exists; must not crash (observed: the real
    // C3 controller library load-faults on a pre-init *set*, so none is probed).
    printf("txpwr: pre-init get_default=%d get_adv=%d\n",
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_DEFAULT),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_ADV));
    ESP_ERROR_CHECK(nvs_flash_init());
    ESP_ERROR_CHECK(nimble_port_init());
    ble_hs_cfg.sync_cb = advertise;
    nimble_port_freertos_init(host);
}
