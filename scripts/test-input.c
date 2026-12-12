/* Send test input exclusively to Xvfb's nested compositor. */
#include <X11/Xlib.h>
#include <X11/extensions/XTest.h>
#include <ctype.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>

int main(int argc, char **argv) {
    const char *display = getenv("EXPLORER_TEST_DISPLAY");
    const char *runtime = getenv("XDG_RUNTIME_DIR");
    const char *home = getenv("HOME");
    const char *wayland = getenv("WAYLAND_DISPLAY");
    const char prefix[] = "/tmp/explorer-portal.";
    if (!display || display[0] != ':' || !isdigit((unsigned char)display[1])
            || strspn(display + 1, "0123456789") != strlen(display + 1)
            || !runtime || strncmp(runtime, prefix, sizeof(prefix)-1)
            || strchr(runtime + sizeof(prefix)-1, '/') || !home || strcmp(home,runtime)
            || !wayland || strcmp(wayland, "wayland-test") || getenv("DISPLAY")) {
        fputs("Expected isolated test display and runtime directory\n", stderr);
        return 2;
    }
    Display *d = XOpenDisplay(display);
    if (!d) return 1;
    Window root = DefaultRootWindow(d), parent, *windows;
    unsigned int count;
    if (!XQueryTree(d, root, &root, &parent, &windows, &count)) {
        XCloseDisplay(d);
        return 1;
    }
    Window active = None;
    for (unsigned int i=0; i<count; ++i) {
        XWindowAttributes attr;
        if (XGetWindowAttributes(d,windows[i],&attr) && attr.map_state==IsViewable && attr.width>500)
            active=windows[i];
    }
    XFree(windows);
    if (active == None) {
        XCloseDisplay(d);
        return 1;
    }
    XSetInputFocus(d,active,RevertToParent,CurrentTime);
    if (argc==4 && !strcmp(argv[1],"click")) {
        XTestFakeMotionEvent(d,-1,atoi(argv[2]),atoi(argv[3]),10);
        XTestFakeButtonEvent(d,1,True,100);
        XTestFakeButtonEvent(d,1,False,50);
        XSync(d,False);
        XCloseDisplay(d);
        return 0;
    }
    if (argc==6 && (!strcmp(argv[1],"drag") || !strcmp(argv[1],"drag-hold"))) {
        int x=atoi(argv[2]), y=atoi(argv[3]), end_x=atoi(argv[4]), end_y=atoi(argv[5]);
        XTestFakeMotionEvent(d,-1,x,y,10);
        XTestFakeButtonEvent(d,1,True,100);
        for (int i=1; i<=45; i++)
            XTestFakeMotionEvent(d,-1,x+(end_x-x)*i/45,y+(end_y-y)*i/45,15);
        if (!strcmp(argv[1],"drag-hold")) {
            XSync(d,False);
            puts("holding");
            fflush(stdout);
            (void)getchar();
        }
        XTestFakeButtonEvent(d,1,False,250);
        XSync(d,False);
        XCloseDisplay(d);
        return 0;
    }
    KeyCode *codes = calloc((size_t)argc, sizeof(*codes));
    if (!codes) {
        XCloseDisplay(d);
        return 1;
    }
    for (int i=1;i<argc;++i) {
        KeySym symbol = XStringToKeysym(argv[i]);
        if (symbol == NoSymbol || !(codes[i] = XKeysymToKeycode(d, symbol))) {
            free(codes);
            XCloseDisplay(d);
            return 2;
        }
    }
    for (int i=1;i<argc;++i)
        XTestFakeKeyEvent(d,codes[i],True,10);
    for (int i=argc-1;i>=1;--i)
        XTestFakeKeyEvent(d,codes[i],False,10);
    free(codes);
    XSync(d,False);
    XCloseDisplay(d);
    return 0;
}
