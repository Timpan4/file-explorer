/* Private Wayland compositor for the picker parent and lifetime checks. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <wayland-server-core.h>
#include <wlr/backend/headless.h>
#include <wlr/render/pixman.h>
#include <wlr/render/wlr_renderer.h>
#include <wlr/types/wlr_compositor.h>
#include <wlr/types/wlr_data_device.h>
#include <wlr/types/wlr_output.h>
#include <wlr/types/wlr_seat.h>
#include <wlr/types/wlr_subcompositor.h>
#include <wlr/types/wlr_xdg_foreign_registry.h>
#include <wlr/types/wlr_xdg_foreign_v2.h>
#include <wlr/types/wlr_xdg_shell.h>

struct view {
    struct wlr_xdg_toplevel *toplevel;
    struct wl_listener commit, parent, destroy;
    bool attached;
};

static struct wlr_output *output;
static struct wl_client *picker_client;
static struct wl_client *importer_client;
static unsigned importer_bindings;
static uint32_t live_import;

static void protocol(void *data, enum wl_protocol_logger_type direction,
                     const struct wl_protocol_logger_message *message) {
    (void)data;
    if (direction != WL_PROTOCOL_LOGGER_REQUEST) return;
    const char *interface = wl_resource_get_class(message->resource);
    const char *method = message->message->name;
    struct wl_client *sender = wl_resource_get_client(message->resource);
    if (!strcmp(interface, "zxdg_importer_v2") && !strcmp(method, "import_toplevel")) {
        if (sender != importer_client || live_import) exit(1);
        live_import = message->arguments[0].n;
        if (!live_import) exit(1);
    }
    if (!strcmp(interface, "zxdg_imported_v2") && !strcmp(method, "destroy")) {
        if (sender != picker_client || live_import != wl_resource_get_id(message->resource)) exit(1);
        printf("released %u\n", live_import);
        live_import = 0;
    }
    /* Graphics drivers also create registries. Count only the importer's
       protocol binding on the connection that owns the picker. */
    if (!strcmp(interface, "wl_registry") && !strcmp(method, "bind") &&
        !strcmp(message->arguments[1].s, "zxdg_importer_v2")) {
        struct wl_client *client = wl_resource_get_client(message->resource);
        if (client != importer_client) {
            importer_client = client;
            importer_bindings = 0;
        }
        importer_bindings++;
    }
}

static void committed(struct wl_listener *listener, void *data) {
    (void)data;
    struct view *view = wl_container_of(listener, view, commit);
    struct wlr_xdg_surface *base = view->toplevel->base;
    if (base->initial_commit) {
        wlr_xdg_toplevel_set_size(view->toplevel, 820, 550);
        wlr_xdg_toplevel_set_activated(view->toplevel, true);
    }
    if (base->surface->mapped) {
        wlr_surface_send_enter(base->surface, output);
    }
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    wlr_surface_send_frame_done(base->surface, &now);
}

static void parent_changed(struct wl_listener *listener, void *data) {
    (void)data;
    struct view *view = wl_container_of(listener, view, parent);
    struct wlr_xdg_toplevel *child = view->toplevel;
    if (!child->parent || view->attached) return;
    if (!child->parent->title || strcmp(child->parent->title, "Parent fixture") ||
        !child->parent->base->surface->mapped ||
        !child->app_id || strcmp(child->app_id, "dev.file-explorer")) {
        fputs("Unexpected parent or child\n", stderr);
        exit(1);
    }
    struct wl_client *client = wl_resource_get_client(child->resource);
    if (client != importer_client || (picker_client && picker_client != client)) exit(1);
    picker_client = client;
    view->attached = true;
    if (!live_import) exit(1);
    printf("attached %u %u\n", importer_bindings, live_import);
}

static void destroyed(struct wl_listener *listener, void *data) {
    (void)data;
    struct view *view = wl_container_of(listener, view, destroy);
    if (view->attached) puts("closed");
    wl_list_remove(&view->commit.link);
    wl_list_remove(&view->parent.link);
    wl_list_remove(&view->destroy.link);
    free(view);
}

static void new_toplevel(struct wl_listener *listener, void *data) {
    (void)listener;
    struct view *view = calloc(1, sizeof(*view));
    if (!view) exit(1);
    view->toplevel = data;
    view->commit.notify = committed;
    view->parent.notify = parent_changed;
    view->destroy.notify = destroyed;
    wl_signal_add(&view->toplevel->base->surface->events.commit, &view->commit);
    wl_signal_add(&view->toplevel->events.set_parent, &view->parent);
    wl_signal_add(&view->toplevel->events.destroy, &view->destroy);
}

int main(void) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    struct wl_display *display = wl_display_create();
    if (!display || wl_display_add_socket(display, "wayland-parent-test") < 0) return 1;
    struct wlr_backend *backend = wlr_headless_backend_create(wl_display_get_event_loop(display));
    struct wlr_renderer *renderer = wlr_pixman_renderer_create();
    if (!backend || !renderer || !wlr_renderer_init_wl_display(renderer, display) ||
        !wlr_compositor_create(display, 6, renderer) ||
        !wlr_subcompositor_create(display) || !wlr_seat_create(display, "test") ||
        !wlr_data_device_manager_create(display)) return 1;
    struct wlr_xdg_shell *shell = wlr_xdg_shell_create(display, 6);
    struct wlr_xdg_foreign_registry *registry = wlr_xdg_foreign_registry_create(display);
    if (!shell || !registry || !wlr_xdg_foreign_v2_create(display, registry)) return 1;
    struct wl_listener listener = {.notify = new_toplevel};
    wl_signal_add(&shell->events.new_toplevel, &listener);
    if (!wl_display_add_protocol_logger(display, protocol, NULL)) return 1;
    output = wlr_headless_add_output(backend, 1440, 900);
    if (!output || !wlr_backend_start(backend)) return 1;
    wlr_output_create_global(output, display);
    puts("ready");
    wl_display_run(display);
    return 0;
}
