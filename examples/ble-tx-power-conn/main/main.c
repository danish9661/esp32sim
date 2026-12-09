// SPDX-License-Identifier: MIT
// BLE TX-power connected-link fixture: a NimBLE GATT server (Battery Service)
// that, on every connection completion, exercises the CONN TX-power slots of
// esp_ble_tx_power_set/get and esp_ble_tx_power_set_enhanced/
// get_enhanced with the connection handle NimBLE reports, printing every
// result and readback as a deterministic `txpwr-conn:` line. The same probes
// run on disconnect (where no slot may be set or read) and again on the next
// connection (whose fresh slot must not inherit the previous link's level).
// Nothing here asserts on a TX-power result: the lines record what the
// controller (real guest controller, or the emulator's virtual one) answered.
#include <assert.h>
#include <stdio.h>
#include "esp_bt.h"
#include "nvs_flash.h"
#include "nimble/nimble_port.h"
#include "nimble/nimble_port_freertos.h"
#include "host/ble_hs.h"
#include "services/gap/ble_svc_gap.h"
#include "services/gatt/ble_svc_gatt.h"

// One past ESP_PWR_LVL_P20 (15) on ESP32-C3/S3/C6.
#define BAD_LEVEL ((esp_power_level_t)16)

static const ble_uuid16_t service = BLE_UUID16_INIT(0x180f);
static const ble_uuid16_t characteristic = BLE_UUID16_INIT(0x2a19);

static int read_value(uint16_t conn, uint16_t attr, struct ble_gatt_access_ctxt *ctx, void *arg)
{
    (void)conn; (void)attr; (void)arg;
    const uint8_t value = 100;
    return os_mbuf_append(ctx->om, &value, sizeof(value)) == 0 ? 0 : BLE_ATT_ERR_INSUFFICIENT_RES;
}

static const struct ble_gatt_svc_def services[] = {
    {.type = BLE_GATT_SVC_TYPE_PRIMARY, .uuid = &service.u,
     .characteristics = (const struct ble_gatt_chr_def[]) {
         {.uuid = &characteristic.u, .access_cb = read_value, .flags = BLE_GATT_CHR_F_READ}, {0}}},
    {0}
};

static uint16_t last_handle;
static unsigned connections;
static int probed_initial;

static void probe_connected(uint16_t handle)
{
    esp_err_t rc;
    const uint16_t wrong = (uint16_t)(handle + 1);
    // The legacy API names a connection by its handle value
    // (ESP_BLE_PWR_TYPE_CONN_HDL0..8 == handle 0..8 in bt.c), so the legacy
    // type for this link is the handle itself.
    const esp_ble_power_type_t legacy_type = (esp_ble_power_type_t)handle;

    printf("txpwr-conn: fresh handle=%u get_enh_conn=%d get_legacy_conn=%d get_default=%d\n",
           (unsigned)handle,
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, handle),
           (int)esp_ble_tx_power_get(legacy_type),
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_DEFAULT, 0));

    rc = esp_ble_tx_power_set_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, handle, ESP_PWR_LVL_P6);
    printf("txpwr-conn: enh set_conn=P6 rc=%d get_enh_conn=%d get_legacy_conn=%d\n", (int)rc,
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, handle),
           (int)esp_ble_tx_power_get(legacy_type));

    rc = esp_ble_tx_power_set(legacy_type, ESP_PWR_LVL_P12);
    printf("txpwr-conn: legacy set_conn=P12 rc=%d get_enh_conn=%d get_legacy_conn=%d\n", (int)rc,
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, handle),
           (int)esp_ble_tx_power_get(legacy_type));

    rc = esp_ble_tx_power_set_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, wrong, ESP_PWR_LVL_P9);
    printf("txpwr-conn: enh set_wrong_conn=%u=P9 rc=%d get_wrong_conn=%d get_conn=%d\n",
           (unsigned)wrong, (int)rc,
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, wrong),
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, handle));

    rc = esp_ble_tx_power_set_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, handle, BAD_LEVEL);
    printf("txpwr-conn: enh set_conn_bad_level rc=%d get_conn=%d\n", (int)rc,
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, handle));

    rc = esp_ble_tx_power_set(legacy_type, BAD_LEVEL);
    printf("txpwr-conn: legacy set_conn_bad_level rc=%d get_legacy_conn=%d\n", (int)rc,
           (int)esp_ble_tx_power_get(legacy_type));
}

static void probe_disconnected(uint16_t handle)
{
    esp_err_t rc;

    printf("txpwr-conn: after-disconnect get_enh_conn=%d get_legacy_conn=%d get_default=%d\n",
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, handle),
           (int)esp_ble_tx_power_get((esp_ble_power_type_t)handle),
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_DEFAULT, 0));

    rc = esp_ble_tx_power_set_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, handle, ESP_PWR_LVL_P9);
    printf("txpwr-conn: after-disconnect set_enh_conn=P9 rc=%d get_enh_conn=%d\n", (int)rc,
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, handle));
}

static void advertise(void);

static int gap(struct ble_gap_event *event, void *arg)
{
    (void)arg;
    switch (event->type) {
    case BLE_GAP_EVENT_CONNECT:
        printf("txpwr-conn: connect n=%u status=%d handle=%u\n", connections + 1,
               (int)event->connect.status, (unsigned)event->connect.conn_handle);
        if (event->connect.status == 0) {
            connections++;
            last_handle = event->connect.conn_handle;
            probe_connected(last_handle);
        } else {
            advertise();
        }
        break;
    case BLE_GAP_EVENT_ENC_CHANGE:
        printf("txpwr-conn: enc_change status=%d handle=%u\n", (int)event->enc_change.status,
               (unsigned)event->enc_change.conn_handle);
        break;
    case BLE_GAP_EVENT_DISCONNECT:
        printf("txpwr-conn: disconnected handle=%u reason=%d\n",
               (unsigned)event->disconnect.conn.conn_handle, (int)event->disconnect.reason);
        last_handle = event->disconnect.conn.conn_handle;
        probe_disconnected(last_handle);
        advertise();
        break;
    default:
        break;
    }
    return 0;
}

static void advertise(void)
{
    uint8_t address_type;
    assert(ble_hs_id_infer_auto(0, &address_type) == 0);
    const struct ble_hs_adv_fields fields = {.flags = 6, .uuids16 = (ble_uuid16_t *)&service,
        .num_uuids16 = 1, .uuids16_is_complete = 1};
    const char name[] = "esp32sim-tx";
    const struct ble_hs_adv_fields response = {.name = (uint8_t *)name,
        .name_len = sizeof(name) - 1, .name_is_complete = 1};
    assert(ble_gap_adv_set_fields(&fields) == 0);
    assert(ble_gap_adv_rsp_set_fields(&response) == 0);
    const struct ble_gap_adv_params params = {.conn_mode = BLE_GAP_CONN_MODE_UND,
        .disc_mode = BLE_GAP_DISC_MODE_GEN, .itvl_min = 0xa0, .itvl_max = 0xa0, .channel_map = 7};
    if (!probed_initial) {
        probed_initial = 1;
        esp_err_t rc;
        printf("txpwr-conn: pre-connect get_default=%d get_enh_conn1=%d get_legacy_hdl1=%d\n",
               (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_DEFAULT),
               (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, 1),
               (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_CONN_HDL1));
        rc = esp_ble_tx_power_set_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, 1, ESP_PWR_LVL_P6);
        printf("txpwr-conn: pre-connect set_enh_conn1=P6 rc=%d get_enh_conn1=%d\n", (int)rc,
               (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, 1));
        // N3 (7) so a connected slot still reading the DEFAULT fallback is
        // distinguishable from the seeded P9 (11) and from any set above.
        rc = esp_ble_tx_power_set_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_DEFAULT, 0, ESP_PWR_LVL_N3);
        printf("txpwr-conn: pre-connect set_default=N3 rc=%d get_default=%d get_enh_default=%d\n", (int)rc,
               (int)esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_DEFAULT),
               (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_DEFAULT, 0));
    }
    assert(ble_gap_adv_start(address_type, NULL, BLE_HS_FOREVER, &params, gap, NULL) == 0);
    puts("txpwr-conn: advertising name=esp32sim-tx service=180f conn_mode=undirected interval_units=160");
}

static void host(void *arg)
{
    (void)arg;
    nimble_port_run();
    nimble_port_freertos_deinit();
}

void app_main(void)
{
    ESP_ERROR_CHECK(nvs_flash_init());
    ESP_ERROR_CHECK(nimble_port_init());
    ble_svc_gap_init();
    ble_svc_gatt_init();
    assert(ble_gatts_count_cfg(services) == 0);
    assert(ble_gatts_add_svcs(services) == 0);
    ble_hs_cfg.sync_cb = advertise;
    nimble_port_freertos_init(host);
}
