/* Clipboard-only Wayland compositor for the native adapter integration test. */
#include <unistd.h>
#include <stdio.h>
#include <wayland-server-core.h>
#include <wlr/types/wlr_data_device.h>
#include <wlr/types/wlr_data_control_v1.h>
#include <wlr/types/wlr_ext_data_control_v1.h>
#include <wlr/types/wlr_seat.h>

static struct wlr_seat *seat;

static void select_source(struct wl_listener *listener, void *data) {
    struct wlr_seat_request_set_selection_event *event = data;
    static unsigned pair;
    if (event->source && (access("reject", F_OK) == 0 ||
            (access("reject-second", F_OK) == 0 && ++pair == 2))) {
        puts("rejected");
        fflush(stdout);
        return;
    }
    wlr_seat_set_selection(seat, event->source, event->serial);
    if (event->source) {
        puts("selected");
        fflush(stdout);
    }
}

int main(void) {
    struct wl_display *display = wl_display_create();
    if (!display) return 1;
    if (wl_display_add_socket(display, "wayland-explorer-test") < 0) {
        wl_display_destroy(display);
        return 1;
    }
    seat = wlr_seat_create(display, "test");
    if (!seat || !wlr_ext_data_control_manager_v1_create(display, 1) ||
            !wlr_data_control_manager_v1_create(display)) {
        wl_display_destroy(display);
        return 1;
    }
    struct wl_listener selection = {.notify = select_source};
    wl_signal_add(&seat->events.request_set_selection, &selection);
    puts("ready");
    fflush(stdout);
    wl_display_run(display);
    return 0;
}
