/* Clipboard-only Wayland compositor for the native adapter integration test. */
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <wayland-server-core.h>
#include <wlr/types/wlr_data_device.h>
#include <wlr/types/wlr_data_control_v1.h>
#include <wlr/types/wlr_ext_data_control_v1.h>
#include <wlr/types/wlr_seat.h>

static struct wlr_seat *seat;
static struct wl_event_source *timer;
static struct wlr_data_source *pending;
static struct wl_listener destroyed;
static uint32_t serial;

static void signal_test(const char *event) {
    puts(event);
    fflush(stdout);
}

static void source_destroyed(struct wl_listener *listener, void *data) {
    (void)data;
    wl_list_remove(&listener->link);
    pending = NULL;
    if (wl_event_source_timer_update(timer, 0) < 0) exit(1);
    signal_test("destroyed");
}

static int accept_later(void *data) {
    (void)data;
    if (!pending) return 0;
    struct wlr_data_source *source = pending;
    wl_list_remove(&destroyed.link);
    pending = NULL;
    wlr_seat_set_selection(seat, source, serial);
    signal_test("selected");
    return 0;
}

static void select_source(struct wl_listener *listener, void *data) {
    (void)listener;
    struct wlr_seat_request_set_selection_event *event = data;
    static unsigned pair;
    if (!event->source) {
        wlr_seat_set_selection(seat, NULL, event->serial);
        return;
    }
    bool reject = access("reject", F_OK) == 0 ||
        (access("reject-second", F_OK) == 0 && ++pair == 2);
    if (reject || access("delay", F_OK) == 0) {
        if (pending) exit(1);
        pending = event->source;
        serial = event->serial;
        destroyed.notify = source_destroyed;
        wl_signal_add(&pending->events.destroy, &destroyed);
        if (!reject && wl_event_source_timer_update(timer, 120) < 0) exit(1);
        signal_test(reject ? "rejected" : "delayed");
        return;
    }
    wlr_seat_set_selection(seat, event->source, event->serial);
    signal_test("selected");
}

int main(void) {
    const char *protocol = getenv("EXPLORER_TEST_PROTOCOL");
    if (!protocol) return 1;
    struct wl_display *display = wl_display_create();
    if (!display) return 1;
    if (wl_display_add_socket(display, "wayland-explorer-test") < 0) {
        wl_display_destroy(display);
        return 1;
    }
    seat = wlr_seat_create(display, "test");
    timer = wl_event_loop_add_timer(wl_display_get_event_loop(display), accept_later, NULL);
    if (!seat || !timer ||
            !((strcmp(protocol, "ext") == 0 && wlr_ext_data_control_manager_v1_create(display, 1)) ||
              (strcmp(protocol, "wlr") == 0 && wlr_data_control_manager_v1_create(display)))) {
        wl_display_destroy(display);
        return 1;
    }
    struct wl_listener selection = {.notify = select_source};
    wl_signal_add(&seat->events.request_set_selection, &selection);
    signal_test("ready");
    wl_display_run(display);
    return 0;
}
