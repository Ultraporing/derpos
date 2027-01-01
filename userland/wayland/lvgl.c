/* LVGL's widgets demo in a Wayland window, as the README of its driver shows; keys go to the focused widget. */
#include <stdio.h>
#include <unistd.h>

#include "lvgl.h"
#include "demos/lv_demos.h"
#include "src/drivers/wayland/lv_wayland.h"

static void clicked(lv_event_t *event)
{
    lv_point_t at;
    (void)event;
    lv_indev_get_point(lv_indev_active(), &at);
    printf("lvgl: clicked %d,%d\n", (int)at.x, (int)at.y);
}

static void typed(lv_event_t *event)
{
    printf("lvgl: key %u\n", (unsigned)lv_event_get_key(event));
}

int main(void)
{
    setvbuf(stdout, NULL, _IOLBF, 0);
    lv_init();
    lv_display_t *display = lv_wayland_window_create(800, 480, "LVGL widgets", NULL);
    if (!display) {
        puts("lvgl: no window");
        return 1;
    }
    lv_group_t *group = lv_group_create();
    lv_group_set_default(group);
    lv_indev_set_group(lv_wayland_get_keyboard(display), group);
    lv_demo_widgets();
    lv_obj_add_event_cb(lv_screen_active(), clicked, LV_EVENT_PRESSED, NULL);
    lv_indev_add_event_cb(lv_wayland_get_pointer(display), clicked, LV_EVENT_PRESSED, NULL);
    lv_indev_add_event_cb(lv_wayland_get_keyboard(display), typed, LV_EVENT_KEY, NULL);
    puts("lvgl: running");
    while (lv_wayland_window_is_open(display)) {
        lv_wayland_timer_handler();
        usleep(5000);
    }
    puts("lvgl: window closed");
    return 0;
}
