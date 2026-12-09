/*
 * SPDX-FileCopyrightText: 2026 Espressif Systems (Shanghai) CO LTD
 *
 * SPDX-License-Identifier: Apache-2.0
 *
 * TWAI (CAN) fixture for the emulator: a loopback self-test, then a normal node that
 * periodically sends an OBD-II Mode 0x01 PID 0x0C (engine RPM) request on id 0x7DF and
 * answers it on id 0x7E8 when it hears one, so two instances (or a host peer) can carry
 * on an OBD-style request/response over pumped frames. Built for esp32s3 and esp32c6
 * with the IDF v5.5.4 esp_driver_twai (`idf.py set-target esp32c6 build`).
 */
#include <stdio.h>
#include <string.h>
#include "freertos/FreeRTOS.h"
#include "freertos/queue.h"
#include "freertos/task.h"
#include "esp_log.h"
#include "esp_twai.h"
#include "esp_twai_onchip.h"

static const char *TAG = "twai_fixture";

/* Any valid output/input pair works: the pins are not wired to anything here. */
#define TWAI_TX_GPIO 4
#define TWAI_RX_GPIO 5
#define TWAI_BITRATE 500000

#define OBD_REQUEST_ID 0x7DFu                    /* functional OBD-II request */
#define OBD_RESPONSE_ID 0x7E8u                   /* ECU response */
#define OBD_MODE_CURRENT_DATA 0x01
#define OBD_PID_RPM 0x0Cu

typedef struct {
    twai_frame_t frame;
    uint8_t data[8];
} rx_slot_t;

static QueueHandle_t rx_queue;
/* Persistent pool: a queue slot copied by value would keep pointing at the ISR's stack. */
#define RX_POOL_DEPTH 16
static rx_slot_t rx_pool[RX_POOL_DEPTH];
static int rx_write_idx;

static bool IRAM_ATTR on_rx_done(twai_node_handle_t handle, const twai_rx_done_event_data_t *edata, void *user_ctx)
{
    (void)edata; (void)user_ctx;
    rx_slot_t *slot = &rx_pool[rx_write_idx];
    slot->frame.buffer = slot->data;
    slot->frame.buffer_len = sizeof(slot->data);
    BaseType_t woken = pdFALSE;
    if (twai_node_receive_from_isr(handle, &slot->frame) == ESP_OK) {
        int idx = rx_write_idx;
        rx_write_idx = (rx_write_idx + 1) % RX_POOL_DEPTH;
        xQueueSendFromISR(rx_queue, &idx, &woken);
    }
    return woken == pdTRUE;
}

static bool IRAM_ATTR on_error(twai_node_handle_t handle, const twai_error_event_data_t *edata, void *user_ctx)
{
    (void)handle; (void)user_ctx;
    ESP_EARLY_LOGW(TAG, "bus error: 0x%x", edata->err_flags.val);
    return false;
}

static twai_node_handle_t make_node(bool loopback)
{
    twai_onchip_node_config_t config = {
        .io_cfg = {
            .tx = TWAI_TX_GPIO,
            .rx = TWAI_RX_GPIO,
            .quanta_clk_out = -1,
            .bus_off_indicator = -1,
        },
        .bit_timing.bitrate = TWAI_BITRATE,
        .fail_retry_cnt = -1,
        .tx_queue_depth = 5,
        .flags.enable_loopback = loopback,
        .flags.enable_self_test = loopback,
    };
    twai_node_handle_t node = NULL;
    ESP_ERROR_CHECK(twai_new_node_onchip(&config, &node));
    twai_event_callbacks_t callbacks = {
        .on_rx_done = on_rx_done,
        .on_error = on_error,
    };
    ESP_ERROR_CHECK(twai_node_register_event_callbacks(node, &callbacks, NULL));
    ESP_ERROR_CHECK(twai_node_enable(node));
    return node;
}

static void dump_frame(const char *what, const twai_frame_t *f)
{
    printf("%s id=%03x ext=%u rtr=%u dlc=%u data=", what, (unsigned)f->header.id,
           (unsigned)f->header.ide, (unsigned)f->header.rtr, (unsigned)f->header.dlc);
    for (int i = 0; i < 8; i++) {
        printf("%02x", f->buffer[i]);
    }
    printf("\n");
    fflush(stdout);
}

static void tx_obd_request(twai_node_handle_t node)
{
    uint8_t data[8] = {0x02, OBD_MODE_CURRENT_DATA, OBD_PID_RPM, 0, 0, 0, 0, 0};
    twai_frame_t frame = {
        .header = {.id = OBD_REQUEST_ID, .dlc = sizeof(data)},
        .buffer = data,
        .buffer_len = sizeof(data),
    };
    esp_err_t err = twai_node_transmit(node, &frame, 1000);
    if (err == ESP_OK) {
        printf("TWAI_TX obd request\n");
    } else {
        printf("TWAI_TX failed err=%x\n", (unsigned)err);
    }
    fflush(stdout);
}

void app_main(void)
{
    printf("TWAI fixture starting (target %s)\n", CONFIG_IDF_TARGET);
    rx_queue = xQueueCreate(RX_POOL_DEPTH, sizeof(int));
    assert(rx_queue != NULL);

    /* Phase 1: loopback + self-test. The transmitted frame must come straight back. */
    twai_node_handle_t loop = make_node(true);
    tx_obd_request(loop);
    int rx_idx;
    if (xQueueReceive(rx_queue, &rx_idx, pdMS_TO_TICKS(2000)) == pdTRUE) {
        rx_slot_t *rx = &rx_pool[rx_idx];
        if (rx->frame.header.id == OBD_REQUEST_ID && rx->data[1] == OBD_MODE_CURRENT_DATA && rx->data[2] == OBD_PID_RPM) {
            dump_frame("TWAI_LOOPBACK_OK", &rx->frame);
        } else {
            dump_frame("TWAI_LOOPBACK_BAD", &rx->frame);
        }
    } else {
        printf("TWAI_LOOPBACK_TIMEOUT\n");
    }
    fflush(stdout);
    ESP_ERROR_CHECK(twai_node_disable(loop));
    ESP_ERROR_CHECK(twai_node_delete(loop));

    /* Phase 2: normal node. Periodic OBD requests out, answers (ours or a peer's) in. */
    twai_node_handle_t node = make_node(false);
    int sent = 0;
    for (;;) {
        if (xQueueReceive(rx_queue, &rx_idx, pdMS_TO_TICKS(250)) == pdTRUE) {
            rx_slot_t *rx = &rx_pool[rx_idx];
            dump_frame("TWAI_RX", &rx->frame);
            if (!rx->frame.header.ide && rx->frame.header.id == OBD_REQUEST_ID
                    && rx->frame.buffer_len >= 3 && rx->data[1] == OBD_MODE_CURRENT_DATA && rx->data[2] == OBD_PID_RPM) {
                /* 1726 rpm: value 0x1AF8, reported as (A*256+B)/4. */
                uint8_t data[8] = {0x04, 0x41, OBD_PID_RPM, 0x1A, 0xF8, 0, 0, 0};
                twai_frame_t frame = {
                    .header = {.id = OBD_RESPONSE_ID, .dlc = sizeof(data)},
                    .buffer = data,
                    .buffer_len = sizeof(data),
                };
                if (twai_node_transmit(node, &frame, 1000) == ESP_OK) {
                    printf("TWAI_OBD_RESP sent\n");
                    fflush(stdout);
                }
            }
            continue;
        }
        tx_obd_request(node);
        if (++sent >= 4) {
            printf("TWAI_FIXTURE_DONE\n");
            fflush(stdout);
            vTaskDelay(pdMS_TO_TICKS(200));
        }
    }
}
