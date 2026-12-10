/*
 * ETM proof fixture for esp32sim (ESP32-C6 / ESP32-P4, IDF v5.5.4 APIs).
 *
 * Adapted from IDF's own ETM tests (components/esp_driver_gptimer/test_apps/gptimer/main/
 * test_gptimer_etm.c and components/esp_driver_mcpwm/test_apps/mcpwm/main/test_mcpwm_etm.c),
 * with serial markers instead of Unity asserts:
 *
 *   A. GPTimer autoreload alarm (100 us) --ETM--> GPIO toggle, edges counted by a GPIO ISR:
 *      prints "ETM_ALARM_TOGGLES <n>" (~1000 after 100 ms).
 *   B. GPIO rising edge --ETM--> GPTimer capture after a 500 ms software delay:
 *      prints "ETM_CAPTURE <ticks>" (~500000).
 *   C. MCPWM comparator A/B matches --ETM--> GPTimer start/stop, the IDF measurement shape:
 *      prints "ETM_MCPWM_MEASURE <ticks>" (~60000 for 100 ms at their settings).
 *
 * Pins: 0 = simulated capture edge (INPUT_OUTPUT), 1 = toggle output (INPUT_OUTPUT, counted),
 * 10 = MCPWM generator output (its waveform is not checked, the ETM measurement is).
 */
#include <stdio.h>
#include <stdint.h>
#include "esp_check.h"
#include "esp_attr.h"
#include "esp_rom_sys.h"
#include "driver/gpio.h"
#include "driver/gpio_etm.h"
#include "driver/gptimer.h"
#include "driver/gptimer_etm.h"
#include "driver/mcpwm_prelude.h"
#include "esp_etm.h"

static volatile uint32_t s_toggle_edges;

static void IRAM_ATTR on_toggle_edge(void *arg)
{
    (void)arg;
    s_toggle_edges++;
}

static void setup_channel(esp_etm_channel_handle_t *chan)
{
    esp_etm_channel_config_t cfg = {};
    ESP_ERROR_CHECK(esp_etm_new_channel(&cfg, chan));
}

/* A: GPTimer alarm -> GPIO toggle, counted. */
static void test_alarm_toggle(void)
{
    const gpio_num_t out_gpio = 1;
    esp_etm_channel_handle_t chan = NULL;
    setup_channel(&chan);

    esp_etm_task_handle_t gpio_task = NULL;
    gpio_etm_task_config_t gpio_task_cfg = { .action = GPIO_ETM_TASK_ACTION_TOG };
    ESP_ERROR_CHECK(gpio_new_etm_task(&gpio_task_cfg, &gpio_task));
    ESP_ERROR_CHECK(gpio_etm_task_add_gpio(gpio_task, out_gpio));

    gpio_config_t out_cfg = {
        .pin_bit_mask = 1ULL << out_gpio,
        .mode = GPIO_MODE_INPUT_OUTPUT,          // INPUT_OUTPUT so the ISR can count the edges
        .intr_type = GPIO_INTR_ANYEDGE,
    };
    ESP_ERROR_CHECK(gpio_config(&out_cfg));
    ESP_ERROR_CHECK(gpio_set_level(out_gpio, 0));
    ESP_ERROR_CHECK(gpio_install_isr_service(0));
    ESP_ERROR_CHECK(gpio_isr_handler_add(out_gpio, on_toggle_edge, NULL));

    gptimer_handle_t timer = NULL;
    gptimer_config_t timer_cfg = {
        .clk_src = GPTIMER_CLK_SRC_DEFAULT,
        .direction = GPTIMER_COUNT_UP,
        .resolution_hz = 1 * 1000 * 1000,
    };
    ESP_ERROR_CHECK(gptimer_new_timer(&timer_cfg, &timer));

    esp_etm_event_handle_t evt = NULL;
    gptimer_etm_event_config_t evt_cfg = { .event_type = GPTIMER_ETM_EVENT_ALARM_MATCH };
    ESP_ERROR_CHECK(gptimer_new_etm_event(timer, &evt_cfg, &evt));

    ESP_ERROR_CHECK(esp_etm_channel_connect(chan, evt, gpio_task));
    ESP_ERROR_CHECK(esp_etm_channel_enable(chan));

    gptimer_alarm_config_t alarm_cfg = {
        .reload_count = 0,
        .alarm_count = 100,                      // 100 us per alarm event
        .flags.auto_reload_on_alarm = true,
    };
    ESP_ERROR_CHECK(gptimer_set_alarm_action(timer, &alarm_cfg));
    ESP_ERROR_CHECK(gptimer_enable(timer));
    ESP_ERROR_CHECK(gptimer_start(timer));

    s_toggle_edges = 0;
    esp_rom_delay_us(100 * 1000);
    ESP_ERROR_CHECK(gptimer_stop(timer));
    printf("ETM_ALARM_TOGGLES %u\n", (unsigned)s_toggle_edges);
    fflush(stdout);

    ESP_ERROR_CHECK(gptimer_disable(timer));
    ESP_ERROR_CHECK(gptimer_del_timer(timer));
    ESP_ERROR_CHECK(gpio_isr_handler_remove(out_gpio));
    ESP_ERROR_CHECK(gpio_etm_task_rm_gpio(gpio_task, out_gpio));
    ESP_ERROR_CHECK(esp_etm_del_task(gpio_task));
    ESP_ERROR_CHECK(esp_etm_del_event(evt));
    ESP_ERROR_CHECK(esp_etm_channel_disable(chan));
    ESP_ERROR_CHECK(esp_etm_del_channel(chan));
}

/* B: GPIO rising edge -> GPTimer capture (the IDF capture test's shape). */
static void test_gpio_edge_capture(void)
{
    const gpio_num_t in_gpio = 0;
    esp_etm_channel_handle_t chan = NULL;
    setup_channel(&chan);

    esp_etm_event_handle_t gpio_evt = NULL;
    gpio_etm_event_config_t gpio_evt_cfg = { .edge = GPIO_ETM_EVENT_EDGE_POS };
    ESP_ERROR_CHECK(gpio_new_etm_event(&gpio_evt_cfg, &gpio_evt));
    ESP_ERROR_CHECK(gpio_etm_event_bind_gpio(gpio_evt, in_gpio));

    gpio_config_t in_cfg = {
        .pin_bit_mask = 1ULL << in_gpio,
        .mode = GPIO_MODE_INPUT_OUTPUT,          // edge simulated by software, as in IDF's test
        .intr_type = GPIO_INTR_DISABLE,
    };
    ESP_ERROR_CHECK(gpio_config(&in_cfg));
    ESP_ERROR_CHECK(gpio_set_level(in_gpio, 0));

    gptimer_handle_t timer = NULL;
    gptimer_config_t timer_cfg = {
        .clk_src = GPTIMER_CLK_SRC_DEFAULT,
        .direction = GPTIMER_COUNT_UP,
        .resolution_hz = 1 * 1000 * 1000,
    };
    ESP_ERROR_CHECK(gptimer_new_timer(&timer_cfg, &timer));

    esp_etm_task_handle_t cap_task = NULL;
    gptimer_etm_task_config_t cap_cfg = { .task_type = GPTIMER_ETM_TASK_CAPTURE };
    ESP_ERROR_CHECK(gptimer_new_etm_task(timer, &cap_cfg, &cap_task));

    ESP_ERROR_CHECK(esp_etm_channel_connect(chan, gpio_evt, cap_task));
    ESP_ERROR_CHECK(esp_etm_channel_enable(chan));
    ESP_ERROR_CHECK(gptimer_enable(timer));
    ESP_ERROR_CHECK(gptimer_start(timer));

    esp_rom_delay_us(500 * 1000);
    ESP_ERROR_CHECK(gpio_set_level(in_gpio, 1));             // rising edge -> capture
    ESP_ERROR_CHECK(gpio_set_level(in_gpio, 0));

    uint64_t captured = 0;
    ESP_ERROR_CHECK(gptimer_get_captured_count(timer, &captured));
    printf("ETM_CAPTURE %llu\n", (unsigned long long)captured);
    fflush(stdout);

    ESP_ERROR_CHECK(gptimer_stop(timer));
    ESP_ERROR_CHECK(gptimer_disable(timer));
    ESP_ERROR_CHECK(gptimer_del_timer(timer));
    ESP_ERROR_CHECK(esp_etm_del_task(cap_task));
    ESP_ERROR_CHECK(esp_etm_del_event(gpio_evt));
    ESP_ERROR_CHECK(esp_etm_channel_disable(chan));
    ESP_ERROR_CHECK(esp_etm_del_channel(chan));
}

/* C: MCPWM comparator matches -> GPTimer start/stop (IDF test_mcpwm_etm.c's measurement). */
static void test_mcpwm_comparator_measure(void)
{
    const uint32_t cmpa = 2000, cmpb = 8000;
    mcpwm_timer_config_t timer_cfg = {
        .group_id = 0,
        .clk_src = MCPWM_TIMER_CLK_SRC_DEFAULT,
        .resolution_hz = 1 * 1000 * 1000,
        .count_mode = MCPWM_TIMER_COUNT_MODE_UP,
        .period_ticks = 10000,
    };
    mcpwm_timer_handle_t mtimer = NULL;
    ESP_ERROR_CHECK(mcpwm_new_timer(&timer_cfg, &mtimer));
    mcpwm_operator_config_t oper_cfg = { .group_id = 0 };
    mcpwm_oper_handle_t oper = NULL;
    ESP_ERROR_CHECK(mcpwm_new_operator(&oper_cfg, &oper));
    ESP_ERROR_CHECK(mcpwm_operator_connect_timer(oper, mtimer));
    ESP_ERROR_CHECK(mcpwm_timer_enable(mtimer));

    mcpwm_cmpr_handle_t cmpr_a = NULL, cmpr_b = NULL;
    mcpwm_comparator_config_t cmpr_cfg = { .flags.update_cmp_on_tez = true };
    ESP_ERROR_CHECK(mcpwm_new_comparator(oper, &cmpr_cfg, &cmpr_a));
    ESP_ERROR_CHECK(mcpwm_new_comparator(oper, &cmpr_cfg, &cmpr_b));
    ESP_ERROR_CHECK(mcpwm_comparator_set_compare_value(cmpr_a, cmpa));
    ESP_ERROR_CHECK(mcpwm_comparator_set_compare_value(cmpr_b, cmpb));

    mcpwm_gen_handle_t gen = NULL;
    mcpwm_generator_config_t gen_cfg = { .gen_gpio_num = 10 };
    ESP_ERROR_CHECK(mcpwm_new_generator(oper, &gen_cfg, &gen));
    ESP_ERROR_CHECK(mcpwm_generator_set_action_on_compare_event(gen,
        MCPWM_GEN_COMPARE_EVENT_ACTION(MCPWM_TIMER_DIRECTION_UP, cmpr_a, MCPWM_GEN_ACTION_HIGH)));
    ESP_ERROR_CHECK(mcpwm_generator_set_action_on_compare_event(gen,
        MCPWM_GEN_COMPARE_EVENT_ACTION(MCPWM_TIMER_DIRECTION_UP, cmpr_b, MCPWM_GEN_ACTION_LOW)));

    esp_etm_channel_handle_t chan_a = NULL, chan_b = NULL;
    setup_channel(&chan_a);
    setup_channel(&chan_b);
    esp_etm_event_handle_t evt_a = NULL, evt_b = NULL;
    mcpwm_cmpr_etm_event_config_t evt_cfg = { .event_type = MCPWM_CMPR_ETM_EVENT_EQUAL };
    ESP_ERROR_CHECK(mcpwm_comparator_new_etm_event(cmpr_a, &evt_cfg, &evt_a));
    ESP_ERROR_CHECK(mcpwm_comparator_new_etm_event(cmpr_b, &evt_cfg, &evt_b));

    gptimer_handle_t timer = NULL;
    gptimer_config_t gpt_cfg = {
        .clk_src = GPTIMER_CLK_SRC_DEFAULT,
        .direction = GPTIMER_COUNT_UP,
        .resolution_hz = 1 * 1000 * 1000,
    };
    ESP_ERROR_CHECK(gptimer_new_timer(&gpt_cfg, &timer));
    esp_etm_task_handle_t start_task = NULL, stop_task = NULL;
    gptimer_etm_task_config_t task_cfg = { .task_type = GPTIMER_ETM_TASK_START_COUNT };
    ESP_ERROR_CHECK(gptimer_new_etm_task(timer, &task_cfg, &start_task));
    task_cfg.task_type = GPTIMER_ETM_TASK_STOP_COUNT;
    ESP_ERROR_CHECK(gptimer_new_etm_task(timer, &task_cfg, &stop_task));
    ESP_ERROR_CHECK(gptimer_enable(timer));

    ESP_ERROR_CHECK(esp_etm_channel_connect(chan_a, evt_a, start_task));
    ESP_ERROR_CHECK(esp_etm_channel_connect(chan_b, evt_b, stop_task));
    ESP_ERROR_CHECK(esp_etm_channel_enable(chan_a));
    ESP_ERROR_CHECK(esp_etm_channel_enable(chan_b));

    ESP_ERROR_CHECK(mcpwm_timer_start_stop(mtimer, MCPWM_TIMER_START_NO_STOP));
    esp_rom_delay_us(100 * 1000);
    ESP_ERROR_CHECK(mcpwm_timer_start_stop(mtimer, MCPWM_TIMER_STOP_EMPTY));

    uint64_t count = 0;
    ESP_ERROR_CHECK(gptimer_get_raw_count(timer, &count));
    printf("ETM_MCPWM_MEASURE %llu\n", (unsigned long long)count);
    fflush(stdout);

    ESP_ERROR_CHECK(gptimer_disable(timer));
    ESP_ERROR_CHECK(gptimer_del_timer(timer));
    ESP_ERROR_CHECK(esp_etm_channel_disable(chan_a));
    ESP_ERROR_CHECK(esp_etm_channel_disable(chan_b));
    ESP_ERROR_CHECK(esp_etm_del_task(start_task));
    ESP_ERROR_CHECK(esp_etm_del_task(stop_task));
    ESP_ERROR_CHECK(esp_etm_del_event(evt_a));
    ESP_ERROR_CHECK(esp_etm_del_event(evt_b));
    ESP_ERROR_CHECK(esp_etm_del_channel(chan_a));
    ESP_ERROR_CHECK(esp_etm_del_channel(chan_b));
    ESP_ERROR_CHECK(mcpwm_timer_disable(mtimer));
    ESP_ERROR_CHECK(mcpwm_del_generator(gen));
    ESP_ERROR_CHECK(mcpwm_del_comparator(cmpr_a));
    ESP_ERROR_CHECK(mcpwm_del_comparator(cmpr_b));
    ESP_ERROR_CHECK(mcpwm_del_operator(oper));
    ESP_ERROR_CHECK(mcpwm_del_timer(mtimer));
}

void app_main(void)
{
    printf("ETM_PROOF_BEGIN\n");
    fflush(stdout);
    test_alarm_toggle();
    test_gpio_edge_capture();
    test_mcpwm_comparator_measure();
    printf("ETM_PROOF_DONE\n");
    fflush(stdout);
}
