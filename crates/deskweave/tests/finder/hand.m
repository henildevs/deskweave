// The hand and the eyes of the test in mod.rs: one line in, one line out. With `other` it is a program
// with a window, and says each key that it gets. Not in Swift, which takes 25 s to build this at first.
#import <AppKit/AppKit.h>

static CGEventSourceRef source;
static CGPoint hand = {5, 200};

static NSString *nextLine(void) {
    char *line = NULL;
    size_t size = 0;
    ssize_t length = getline(&line, &size, stdin);
    NSString *text = length > 0 ? [[NSString alloc] initWithBytes:line length:length - 1 encoding:NSUTF8StringEncoding] : nil;
    free(line);
    return text;
}

static void other(void) {
    NSApplication *app = NSApplication.sharedApplication;
    app.activationPolicy = NSApplicationActivationPolicyRegular;
    NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(20, 60, 200, 100)
                                                   styleMask:NSWindowStyleMaskTitled
                                                     backing:NSBackingStoreBuffered
                                                       defer:NO];
    [window makeKeyAndOrderFront:nil];
    [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown handler:^NSEvent *(NSEvent *event) {
        printf("key %d\n", event.keyCode);
        return nil;
    }];
    [NSThread detachNewThreadWithBlock:^{
        while (nextLine()) dispatch_async(dispatch_get_main_queue(), ^{ [app activateIgnoringOtherApps:YES]; });
        exit(0);
    }];
    [app run];
}

static void post(CGEventType kind, CGPoint to, double dx) {
    CGEventRef event = CGEventCreateMouseEvent(source, kind, to, kCGMouseButtonLeft);
    CGEventSetIntegerValueField(event, kCGMouseEventDeltaX, dx);
    CGEventSetIntegerValueField(event, kCGMouseEventDeltaY, to.y - hand.y);
    if (kind == kCGEventLeftMouseDown || kind == kCGEventLeftMouseUp)
        CGEventSetIntegerValueField(event, kCGMouseEventClickState, 1);
    hand = to;
    CGEventPost(kCGHIDEventTap, event);
    CFRelease(event);
    usleep(8000);
}

static void glide(CGEventType kind, CGPoint to) {
    CGPoint from = hand;
    int steps = MAX(1, hypot(to.x - from.x, to.y - from.y) / 20);
    for (int i = 1; i <= steps; i++) {
        double k = (double)i / steps;
        CGPoint at = {round(from.x + (to.x - from.x) * k), round(from.y + (to.y - from.y) * k)};
        post(kind, at, at.x - hand.x);
    }
}

static id ask(id element, CFStringRef name) {
    CFTypeRef answer = NULL;
    AXUIElementCopyAttributeValue((__bridge AXUIElementRef)element, name, &answer);
    return CFBridgingRelease(answer);
}

// Where the file `name` is shown in `element` or in something in it.
static BOOL find(id element, NSString *name, int depth, CGRect *frame) {
    NSArray *kinds = @[ @"AXImage", @"AXTextField", @"AXStaticText" ];
    BOOL isIt = NO;
    for (NSString *what in @[ @"AXFilename", @"AXTitle", @"AXValue" ])
        isIt |= [ask(element, (__bridge CFStringRef)what) isEqual:name];
    id at = ask(element, kAXPositionAttribute), size = ask(element, kAXSizeAttribute);
    if (isIt && at && size && [kinds containsObject:ask(element, kAXRoleAttribute) ?: @""])
        return AXValueGetValue((__bridge AXValueRef)at, kAXValueTypeCGPoint, &frame->origin)
            && AXValueGetValue((__bridge AXValueRef)size, kAXValueTypeCGSize, &frame->size);
    if (depth == 14) return NO;
    for (id child in ask(element, kAXChildrenAttribute))
        if (find(child, name, depth + 1, frame)) return YES;
    return NO;
}

static id finderWindow(NSString *title) {
    pid_t finder = [NSRunningApplication runningApplicationsWithBundleIdentifier:@"com.apple.finder"].firstObject.processIdentifier;
    if (!finder) return nil;
    id app = CFBridgingRelease(AXUIElementCreateApplication(finder));
    for (id window in ask(app, kAXWindowsAttribute))
        if ([ask(window, kAXTitleAttribute) isEqual:title]) return window;
    return nil;
}

static BOOL isDragSeen(void) {
    NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly, kCGNullWindowID));
    for (NSDictionary *window in windows)
        if ([window[(id)kCGWindowLayer] intValue] == CGWindowLevelForKey(kCGDraggingWindowLevelKey)) return YES;
    return NO;
}

static NSString *answer(NSArray<NSString *> *words) {
    NSString *what = words[0];
    CGPoint to = words.count == 3 ? CGPointMake(words[1].doubleValue, words[2].doubleValue) : hand;
    if ([what isEqual:@"icon"]) {
        CGRect frame;
        id window = finderWindow(words[1]);
        if (!window || !find(window, words[2], 0, &frame)) return @"none";
        double y = MIN(CGRectGetMidY(frame), frame.origin.y + 30);
        return [NSString stringWithFormat:@"%d %d", (int)CGRectGetMidX(frame), (int)y];
    } else if ([what isEqual:@"close"]) {
        id window = finderWindow(words[1]), button = window ? ask(window, kAXCloseButtonAttribute) : nil;
        if (button) AXUIElementPerformAction((__bridge AXUIElementRef)button, kAXPressAction);
    } else if ([what isEqual:@"press"]) {
        glide(kCGEventMouseMoved, to);
        post(kCGEventLeftMouseDown, to, 0);
    } else if ([what isEqual:@"drag"]) {
        glide(kCGEventLeftMouseDragged, to);
    } else if ([what isEqual:@"push"]) {
        // A hand that pushes on against the right edge.
        glide(kCGEventLeftMouseDragged, CGPointMake(CGDisplayBounds(CGMainDisplayID()).size.width - 1, hand.y));
        for (int i = 0; i < 5; i++) post(kCGEventLeftMouseDragged, hand, 12);
    } else if ([what isEqual:@"up"]) {
        post(kCGEventLeftMouseUp, hand, 0);
    } else if ([what isEqual:@"seen"]) {
        return isDragSeen() ? @"yes" : @"no";
    } else if ([what isEqual:@"key"]) {
        for (int down = 1; down >= 0; down--) {
            CGEventRef event = CGEventCreateKeyboardEvent(source, 0, down);
            CGEventPost(kCGHIDEventTap, event);
            CFRelease(event);
        }
    } else {
        return @"what?";
    }
    return @"ok";
}

int main(int count, char **words) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    if (count > 1) @autoreleasepool { other(); }
    source = CGEventSourceCreate(kCGEventSourceStateHIDSystemState);
    for (;;) @autoreleasepool {
        NSString *line = nextLine();
        if (!line) return 0;
        puts([answer([line componentsSeparatedByString:@" "]) UTF8String]);
    }
}
