// SPDX-License-Identifier: MIT
// Classic-ESP32 BLE TX-power connected-link fixture: a Bluedroid (BLE-only)
// GATT server (Battery Service) that, on every ESP_GATTS_CONNECT_EVT,
// exercises the legacy CONN TX-power slots of esp_ble_tx_power_set/get with
// the HCI connection handle that event reports (ESP_GATTS connect carries
// both conn_id and conn_handle; the legacy power type for a link is
// ESP_BLE_PWR_TYPE_CONN_HDL<handle>, i.e. the handle value 0..8 cast to
// esp_ble_power_type_t, as in examples/ble-tx-power-conn for NimBLE), prints
// every result and readback as a deterministic `txpwr-classic-conn:` line,
// then probes again on disconnect (where no slot may be set or read) so a
// reconnect's fresh slot must not inherit the previous link's level. Nothing
// here asserts on a TX-power result: the lines record what the controller
// answered. This extends examples/ble-tx-power-classic (a broadcaster whose
// CONN probes ran with no link up) to a live classic link.
//
// Expected values follow ESP-IDF v5.5.4 classic semantics, for which there is
// no real-controller ground truth in this emulator (no classic full mode):
//   - components/bt/controller/esp32/bt.c:1999 esp_ble_tx_power_set maps
//     every ble_txpwr_set failure to ESP_ERR_INVALID_ARG (0x102 = 258) — a
//     bad level, a bad type and a CONN set with no matching live link alike;
//     esp_ble_tx_power_get (bt.c:2008) returns ble_txpwr_get directly.
//   - components/bt/include/esp32/include/esp_bt.h:360-363: connection TX
//     power "can only be set after the connection is established" and
//     ESP_BLE_PWR_TYPE_DEFAULT sets the power for types not set before; if
//     none is set the system uses ESP_PWR_LVL_P3 for all types.
//   - esp_bt.h:366-378,385-392: CONN types are HDL0..HDL8 (0..8), levels are
//     0..7 (ESP_PWR_LVL_N12=0 .. ESP_PWR_LVL_P9=7, P3=5, P6=6, N3=3).
// On the C3 family (examples/ble-tx-power-conn, real full-mode controller) a
// live unset CONN slot reads the DEFAULT fallback and a wrong handle reads
// 255 / refuses; the classic wrapper differs only in the error code (258
// where C3 returns ESP_FAIL -1). The header note "After disconnecting, the
// corresponding TX power will not be affected" (esp_bt.h:361-362) is about
// other types' stored values; whether a disconnected CONN slot still reads
// back on the classic library is exactly what the after-disconnect lines
// record — the emulator's model (and the C3 ground truth) reads 255.
#include <assert.h>
#include <stdio.h>
#include <string.h>
#include "esp_bt.h"
#include "esp_bt_main.h"
#include "esp_gap_ble_api.h"
#include "esp_gatt_common_api.h"
#include "esp_gatts_api.h"
#include "nvs_flash.h"

#define APP_ID 0
// One past ESP_PWR_LVL_P9 (7) on the classic ESP32.
#define BAD_LEVEL ((esp_power_level_t)8)

// Raw advertising data: flags, complete 16-bit Battery Service UUID and
// complete local name. (esp_ble_gap_config_adv_data rejects a 2-byte
// service_uuid_len: IDF v5.5.4 esp_gap_ble_api.c requires it to be a
// multiple of 16, as in examples/ble-tx-power-classic.)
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

static uint16_t service_handle;
static uint16_t char_handle;
static uint8_t char_value = 100;
static uint16_t last_handle;
static unsigned connections;

static void probe_preconnect(void)
{
    esp_err_t rc;
    printf("txpwr-classic-conn: begin controller_status=%d\n", (int)esp_bt_controller_get_status());
    printf("txpwr-classic-conn: pre-connect get_default=%d get_conn1=%d\n",
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_DEFAULT),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_CONN_HDL1));

    // N3 (3) so a connected slot still reading the DEFAULT fallback is
    // distinguishable from the seeded P3 (5) and from any set below.
    rc = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_DEFAULT, ESP_PWR_LVL_N3);
    printf("txpwr-classic-conn: pre-connect set_default=N3 rc=%d get_default=%d get_conn1=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_DEFAULT),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_CONN_HDL1));

    rc = esp_ble_tx_power_set(ESP_BLE_PWR_TYPE_CONN_HDL1, ESP_PWR_LVL_P6);
    printf("txpwr-classic-conn: pre-connect set_conn1=P6 rc=%d get_conn1=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_CONN_HDL1));
}

static void probe_connected(uint16_t handle)
{
    esp_err_t rc;
    if (handle > 8) {
        // Legacy CONN types only name handles 0..8; a peer allocating more
        // cannot be probed through this API. Record it instead of silently
        // aliasing ADV (9) or another slot.
        printf("txpwr-classic-conn: handle_out_of_range handle=%u\n", (unsigned)handle);
        return;
    }
    const esp_ble_power_type_t type = (esp_ble_power_type_t)handle;
    const esp_ble_power_type_t wrong_type = (esp_ble_power_type_t)(handle + 1);

    printf("txpwr-classic-conn: fresh get_conn=%d get_default=%d\n",
           (int)esp_ble_tx_power_get(type),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_DEFAULT));

    rc = esp_ble_tx_power_set(type, ESP_PWR_LVL_P6);
    printf("txpwr-classic-conn: set_conn=P6 rc=%d get_conn=%d get_default=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(type),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_DEFAULT));

    rc = esp_ble_tx_power_set(wrong_type, ESP_PWR_LVL_P3);
    printf("txpwr-classic-conn: set_wrong_conn=%u=P3 rc=%d get_wrong_conn=%d get_conn=%d\n",
           (unsigned)(handle + 1), (int)rc,
           (int)esp_ble_tx_power_get(wrong_type),
           (int)esp_ble_tx_power_get(type));

    rc = esp_ble_tx_power_set(type, BAD_LEVEL);
    printf("txpwr-classic-conn: set_conn_bad_level8 rc=%d get_conn=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(type));

    rc = esp_ble_tx_power_set(type, (esp_power_level_t)-1);
    printf("txpwr-classic-conn: set_conn_bad_level_neg1 rc=%d get_conn=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(type));

    rc = esp_ble_tx_power_set(type, ESP_PWR_LVL_P9);
    printf("txpwr-classic-conn: set_conn=P9 rc=%d get_conn=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(type));
}

static void probe_disconnected(uint16_t handle)
{
    esp_err_t rc;
    const esp_ble_power_type_t type = (esp_ble_power_type_t)handle;

    printf("txpwr-classic-conn: after-disconnect get_conn=%d get_default=%d\n",
           (int)esp_ble_tx_power_get(type),
           (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_DEFAULT));

    rc = esp_ble_tx_power_set(type, ESP_PWR_LVL_P3);
    printf("txpwr-classic-conn: after-disconnect set_conn=P3 rc=%d get_conn=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(type));
}

static void gap_handler(esp_gap_ble_cb_event_t event, esp_ble_gap_cb_param_t *param)
{
    switch (event) {
    case ESP_GAP_BLE_ADV_DATA_RAW_SET_COMPLETE_EVT:
        assert(esp_ble_gap_start_advertising(&adv_params) == ESP_OK);
        break;
    case ESP_GAP_BLE_ADV_START_COMPLETE_EVT:
        if (param->adv_start_cmpl.status == ESP_BT_STATUS_SUCCESS) {
            puts("txpwr-classic-conn: advertising name=esp32sim service=180f interval_units=160 channels=37,38,39");
        }
        break;
    default:
        break;
    }
}

static void gatts_handler(esp_gatts_cb_event_t event, esp_gatt_if_t gatts_if, esp_ble_gatts_cb_param_t *param)
{
    switch (event) {
    case ESP_GATTS_REG_EVT: {
        esp_gatt_srvc_id_t service_id = {
            .is_primary = true,
            .id.inst_id = 0x00,
            .id.uuid.len = ESP_UUID_LEN_16,
            .id.uuid.uuid.uuid16 = 0x180f,
        };
        assert(esp_ble_gatts_create_service(gatts_if, &service_id, 4) == ESP_OK);
        break;
    }
    case ESP_GATTS_CREATE_EVT: {
        esp_bt_uuid_t char_uuid = {.len = ESP_UUID_LEN_16, .uuid.uuid16 = 0x2a19};
        esp_attr_value_t char_val = {.attr_max_len = 1, .attr_len = 1, .attr_value = &char_value};
        service_handle = param->create.service_handle;
        assert(esp_ble_gatts_start_service(service_handle) == ESP_OK);
        assert(esp_ble_gatts_add_char(service_handle, &char_uuid,
                                       ESP_GATT_PERM_READ | ESP_GATT_PERM_WRITE,
                                       ESP_GATT_CHAR_PROP_BIT_READ | ESP_GATT_CHAR_PROP_BIT_WRITE,
                                       &char_val, NULL) == ESP_OK);
        break;
    }
    case ESP_GATTS_ADD_CHAR_EVT:
        char_handle = param->add_char.attr_handle;
        break;
    case ESP_GATTS_READ_EVT: {
        if (!param->read.need_rsp) {
            break;
        }
        esp_gatt_rsp_t rsp;
        memset(&rsp, 0, sizeof(rsp));
        rsp.attr_value.handle = param->read.handle;
        if (param->read.handle == char_handle && param->read.offset == 0) {
            rsp.attr_value.value[0] = char_value;
            rsp.attr_value.len = 1;
        }
        assert(esp_ble_gatts_send_response(gatts_if, param->read.conn_id, param->read.trans_id,
                                           ESP_GATT_OK, &rsp) == ESP_OK);
        break;
    }
    case ESP_GATTS_WRITE_EVT:
        if (param->write.need_rsp) {
            assert(esp_ble_gatts_send_response(gatts_if, param->write.conn_id, param->write.trans_id,
                                               ESP_GATT_OK, NULL) == ESP_OK);
        }
        break;
    case ESP_GATTS_CONNECT_EVT:
        connections++;
        last_handle = param->connect.conn_handle;
        printf("txpwr-classic-conn: connect n=%u conn_id=%u conn_handle=%u\n", connections,
               (unsigned)param->connect.conn_id, (unsigned)param->connect.conn_handle);
        probe_connected(last_handle);
        break;
    case ESP_GATTS_DISCONNECT_EVT:
        printf("txpwr-classic-conn: disconnected conn_id=%u reason=%d\n",
               (unsigned)param->disconnect.conn_id, (int)param->disconnect.reason);
        probe_disconnected(last_handle);
        assert(esp_ble_gap_start_advertising(&adv_params) == ESP_OK);
        break;
    default:
        break;
    }
}

void app_main(void)
{
    ESP_ERROR_CHECK(nvs_flash_init());
    esp_bt_controller_config_t bt_cfg = BT_CONTROLLER_INIT_CONFIG_DEFAULT();
    ESP_ERROR_CHECK(esp_bt_controller_init(&bt_cfg));
    ESP_ERROR_CHECK(esp_bt_controller_enable(ESP_BT_MODE_BLE));
    ESP_ERROR_CHECK(esp_bluedroid_init());
    ESP_ERROR_CHECK(esp_bluedroid_enable());
    ESP_ERROR_CHECK(esp_ble_gap_register_callback(gap_handler));
    ESP_ERROR_CHECK(esp_ble_gatts_register_callback(gatts_handler));
    ESP_ERROR_CHECK(esp_ble_gatts_app_register(APP_ID));
    ESP_ERROR_CHECK(esp_ble_gap_set_device_name("esp32sim"));
    probe_preconnect();
    ESP_ERROR_CHECK(esp_ble_gap_config_adv_data_raw((uint8_t *)adv_raw_data, sizeof(adv_raw_data)));
}
