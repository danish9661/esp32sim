// SPDX-License-Identifier: MIT
// Two-simultaneous-link fixture for the ESP32-C3 full-mode controller: a
// NimBLE GATT server (Battery Service) that re-advertises after every
// connection completion, so a second central can connect while the first
// link stays up. On every connect it probes that handle's CONN TX-power
// slot (fresh readback, set P6, readback, and the other live handle's
// slot), and on every disconnect it probes the dead handle's slot and the
// survivor's. Every result is a deterministic `twolink:` serial line: the
// same firmware is the ground truth for what the real C3 controller lib
// answers with two links up. Nothing asserts on a TX-power result.
#include <assert.h>
#include <stdio.h>
#include <string.h>
#include "esp_bt.h"
#include "nvs_flash.h"
#include "nimble/nimble_port.h"
#include "nimble/nimble_port_freertos.h"
#include "host/ble_hs.h"
#include "services/gap/ble_svc_gap.h"
#include "services/gatt/ble_svc_gatt.h"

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

static uint16_t live_handles[2];
static unsigned live_count;
static unsigned connections;
static int probed_initial;
static int advertising_on;

static void probe_connected(uint16_t handle)
{
    esp_err_t rc;
    printf("twolink: fresh handle=%u get_enh_conn=%d get_default=%d\n",
           (unsigned)handle,
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, handle),
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_DEFAULT, 0));

    rc = esp_ble_tx_power_set_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, handle, ESP_PWR_LVL_P6);
    printf("twolink: set_conn handle=%u rc=%d get_enh_conn=%d\n", (unsigned)handle, (int)rc,
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, handle));

    for (unsigned i = 0; i < live_count; i++) {
        if (live_handles[i] != handle) {
            printf("twolink: other_slot handle=%u get_enh_conn=%d\n",
                   (unsigned)live_handles[i],
                   (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, live_handles[i]));
        }
    }
}

static void probe_disconnected(uint16_t handle)
{
    printf("twolink: after-disconnect handle=%u get_enh_conn=%d\n",
           (unsigned)handle,
           (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, handle));
    for (unsigned i = 0; i < live_count; i++) {
        printf("twolink: survivor handle=%u get_enh_conn=%d\n",
               (unsigned)live_handles[i],
               (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, live_handles[i]));
    }
}

static void advertise(void);

static int gap(struct ble_gap_event *event, void *arg)
{
    (void)arg;
    switch (event->type) {
    case BLE_GAP_EVENT_CONNECT:
        printf("twolink: connect n=%u status=%d handle=%u\n", connections + 1,
               (int)event->connect.status, (unsigned)event->connect.conn_handle);
        advertising_on = 0; /* the connection consumed the advertising activity */
        if (event->connect.status == 0) {
            connections++;
            if (live_count < 2) {
                live_handles[live_count++] = event->connect.conn_handle;
            }
            probe_connected(event->connect.conn_handle);
        }
        /* Re-advertise while connected, so a second central can connect. */
        advertise();
        break;
    case BLE_GAP_EVENT_DISCONNECT: {
        uint16_t handle = event->disconnect.conn.conn_handle;
        printf("twolink: disconnected handle=%u reason=%d\n",
               (unsigned)handle, (int)event->disconnect.reason);
        for (unsigned i = 0; i < live_count; i++) {
            if (live_handles[i] == handle) {
                live_handles[i] = live_handles[--live_count];
                break;
            }
        }
        probe_disconnected(handle);
        if (!advertising_on) {
            advertise();
        }
        break;
    }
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
    const char name[] = "esp32sim-2link";
    const struct ble_hs_adv_fields response = {.name = (uint8_t *)name,
        .name_len = sizeof(name) - 1, .name_is_complete = 1};
    assert(ble_gap_adv_set_fields(&fields) == 0);
    assert(ble_gap_adv_rsp_set_fields(&response) == 0);
    const struct ble_gap_adv_params params = {.conn_mode = BLE_GAP_CONN_MODE_UND,
        .disc_mode = BLE_GAP_DISC_MODE_GEN, .itvl_min = 0xa0, .itvl_max = 0xa0, .channel_map = 7};
    if (!probed_initial) {
        probed_initial = 1;
        esp_err_t rc;
        printf("twolink: pre-connect get_enh_conn1=%d get_default=%d\n",
               (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, 1),
               (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_DEFAULT, 0));
        rc = esp_ble_tx_power_set_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, 1, ESP_PWR_LVL_P6);
        printf("twolink: pre-connect set_enh_conn1=P6 rc=%d get_enh_conn1=%d\n", (int)rc,
               (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_CONN, 1));
        /* N3 (encoded 7) so a fresh CONN slot reading the DEFAULT fallback is
           distinguishable from the seeded P9 and from the P6 set per link. */
        rc = esp_ble_tx_power_set_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_DEFAULT, 0, ESP_PWR_LVL_N3);
        printf("twolink: pre-connect set_default=N3 rc=%d get_default=%d\n", (int)rc,
               (int)esp_ble_tx_power_get_enhanced(ESP_BLE_ENHANCED_PWR_TYPE_DEFAULT, 0));
    }
    int rc = ble_gap_adv_start(address_type, NULL, BLE_HS_FOREVER, &params, gap, NULL);
    if (rc == 0) {
        advertising_on = 1;
        puts("twolink: advertising");
    } else {
        printf("twolink: advertise_refused rc=%d\n", rc);
    }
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
