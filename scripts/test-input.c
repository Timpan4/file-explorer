/* Send test input exclusively to Xvfb's nested compositor. */
#include <X11/Xlib.h>
#include <X11/extensions/XTest.h>
#include <assert.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>

int main(int argc, char **argv) {
    const char *display = getenv("EXPLORER_TEST_DISPLAY");
    const char *runtime = getenv("XDG_RUNTIME_DIR");
    assert(display && *display == ':' && runtime && !strncmp(runtime,"/tmp/explorer-",14));
    Display *d = XOpenDisplay(display);
    assert(d);
    Window root = DefaultRootWindow(d), parent, *windows;
    unsigned int count;
    assert(XQueryTree(d, root, &root, &parent, &windows, &count));
    Window active = None;
    for (unsigned int i=0; i<count; ++i) {
        XWindowAttributes attr;
        if (XGetWindowAttributes(d,windows[i],&attr) && attr.map_state==IsViewable && attr.width>500)
            active=windows[i];
    }
    assert(active);
    XSetInputFocus(d,active,RevertToParent,CurrentTime);
    XFree(windows);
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
    for (int i=1;i<argc;++i) {
        KeyCode code = XKeysymToKeycode(d,XStringToKeysym(argv[i]));
        assert(code);
        XTestFakeKeyEvent(d,code,True,10);
    }
    for (int i=argc-1;i>=1;--i) {
        KeyCode code = XKeysymToKeycode(d,XStringToKeysym(argv[i]));
        XTestFakeKeyEvent(d,code,False,10);
    }
    XSync(d,False);
    XCloseDisplay(d);
    return 0;
}
