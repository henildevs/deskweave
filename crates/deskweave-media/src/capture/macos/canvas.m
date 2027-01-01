// SPDX-License-Identifier: GPL-3.0-only
//
// Only for the tests beside it, which build it with clang: a picture over a whole display, and displays that are not
// there. AppKit draws only in the main thread of a program, and a test has none. Each line it reads is an order; when that is
// done, it writes a line.
#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>

// macOS has these, but Apple does not describe them. Nothing of Weave may use them.
@interface CGVirtualDisplayDescriptor : NSObject
@property(retain) dispatch_queue_t queue;
@property(retain) NSString *name;
@property unsigned int maxPixelsWide, maxPixelsHigh, vendorID, productID, serialNum;
@property CGSize sizeInMillimeters;
@end
@interface CGVirtualDisplayMode : NSObject
- (instancetype)initWithWidth:(unsigned int)width height:(unsigned int)height refreshRate:(double)rate;
@end
@interface CGVirtualDisplaySettings : NSObject
@property(retain) NSArray *modes;
@property unsigned int hiDPI;
@end
@interface CGVirtualDisplay : NSObject
- (instancetype)initWithDescriptor:(CGVirtualDisplayDescriptor *)descriptor;
- (BOOL)applySettings:(CGVirtualDisplaySettings *)settings;
@property(readonly) unsigned int displayID;
@end

static CGVirtualDisplay *display;
static size_t width, height;
static uint32_t *pixels;

@interface Canvas : NSView
@end
@implementation Canvas
- (void)drawRect:(NSRect)dirty {
  NSData *bytes = [NSData dataWithBytesNoCopy:pixels length:width * height * 4 freeWhenDone:NO];
  CGDataProviderRef from = CGDataProviderCreateWithCFData((__bridge CFDataRef)bytes);
  CGColorSpaceRef colours = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
  CGImageRef image = CGImageCreate(width, height, 8, 32, width * 4, colours,
      kCGImageAlphaNoneSkipFirst | kCGBitmapByteOrder32Little, from, NULL, false, kCGRenderingIntentDefault);
  CGContextRef to = NSGraphicsContext.currentContext.CGContext;
  CGContextSetInterpolationQuality(to, kCGInterpolationNone);
  CGContextDrawImage(to, self.bounds, image);
  CGImageRelease(image), CGColorSpaceRelease(colours), CGDataProviderRelease(from);
}
@end
static NSWindow *window;
static CGDirectDisplayID under;

// When a display comes or goes, macOS puts the others elsewhere, at times seconds later. The window would stay where it was.
static void follow(void) {
  CGRect area = CGDisplayBounds(under);
  // AppKit counts from the lower edge of the main display.
  double top = CGDisplayBounds(CGMainDisplayID()).size.height;
  if (CGDisplayIsActive(under) == 1) [window setFrameOrigin:NSMakePoint(area.origin.x, top - NSMaxY(area))];
}

// The same as `drawn` in the tests.
static uint32_t colour(uint32_t x, uint32_t y, uint32_t kind) {
  if (kind) return (x * 31 + y * (kind * 7 + 1) + kind * 0x010903) & 0xffffff;
  if (x % 2 == 0 && y % 3 == 0) return 0xffffff;
  if (x % 2 == 1 && y % 3 == 1) return 0;
  return (x * 7 + y * 131) * 0x010305 & 0xffffff;
}

static void fill(uint32_t x, uint32_t y, uint32_t across, uint32_t down, uint32_t kind) {
  for (uint32_t v = y; v < y + down && v < height; v++)
    for (uint32_t u = x; u < x + across && u < width; u++) pixels[v * width + u] = colour(u, v, kind);
  double scale = window.backingScaleFactor;
  NSRect area = NSMakeRect(x / scale, (height - (double)y - down) / scale, across / scale, down / scale);
  [window.contentView setNeedsDisplayInRect:NSInsetRect(area, -1, -1)];
  [window displayIfNeeded];
  [CATransaction flush];
}

static void set_mode(CGDirectDisplayID which, size_t points, size_t dots, bool is_main) {
  NSDictionary *all = @{(__bridge NSString *)kCGDisplayShowDuplicateLowResolutionModes : @YES};
  NSArray *modes = CFBridgingRelease(CGDisplayCopyAllDisplayModes(which, (__bridge CFDictionaryRef)all));
  CGDirectDisplayID before = CGMainDisplayID();
  CGDisplayConfigRef change;
  CGBeginDisplayConfiguration(&change);
  for (id one in modes) {
    CGDisplayModeRef mode = (__bridge CGDisplayModeRef)one;
    if (CGDisplayModeGetWidth(mode) == points && CGDisplayModeGetPixelWidth(mode) == dots) {
      CGConfigureDisplayWithDisplayMode(change, which, mode, NULL);
      break;
    }
  }
  if (is_main && before != which) {
    CGConfigureDisplayOrigin(change, which, 0, 0);
    CGConfigureDisplayOrigin(change, before, (int32_t)points, 0);
  }
  CGCompleteDisplayConfiguration(change, kCGConfigureForSession);
}

static void obey(char *order) {
  uint32_t a = 0, b = 0, c = 0, d = 0, e = 0;
  char what[20] = "";
  sscanf(order, "%19s %u %u %u %u %u", what, &a, &b, &c, &d, &e);
  if (!strcmp(what, "display")) { // width and height in points, dots for a point, serial number, whether it becomes the main one
    CGVirtualDisplayDescriptor *is = [NSClassFromString(@"CGVirtualDisplayDescriptor") new];
    is.queue = dispatch_get_global_queue(0, 0), is.name = @"Test";
    is.maxPixelsWide = 5120, is.maxPixelsHigh = 3200, is.sizeInMillimeters = CGSizeMake(340, 210);
    is.vendorID = 0x1234, is.productID = 0x5678, is.serialNum = d;
    CGVirtualDisplay *new = [[NSClassFromString(@"CGVirtualDisplay") alloc] initWithDescriptor:is];
    CGVirtualDisplaySettings *how = [NSClassFromString(@"CGVirtualDisplaySettings") new];
    Class mode = NSClassFromString(@"CGVirtualDisplayMode");
    how.hiDPI = c > 1;
    how.modes = @[
      [[mode alloc] initWithWidth:a * c height:b * c refreshRate:60], [[mode alloc] initWithWidth:a height:b refreshRate:60]
    ];
    [new applySettings:how];
    display = new;
    sleep(2);
    if (e) set_mode(new.displayID, a, a * c, true);
    sleep(1);
  } else if (!strcmp(what, "mode")) { // points, dots
    set_mode(CGMainDisplayID(), a, b, false);
  } else if (!strcmp(what, "gone")) {
    [window orderOut:nil]; // or macOS lays it on another display
    display = nil;
  } else if (!strcmp(what, "canvas")) {
    CGDirectDisplayID here = under = display ? display.displayID : CGMainDisplayID();
    CGDisplayModeRef mode = CGDisplayCopyDisplayMode(here);
    width = CGDisplayModeGetPixelWidth(mode), height = CGDisplayModeGetPixelHeight(mode);
    CGDisplayModeRelease(mode);
    // AppKit counts from the lower edge of the main display.
    NSRect area = CGDisplayBounds(here);
    area.origin.y = CGDisplayBounds(CGMainDisplayID()).size.height - NSMaxY(area);
    free(pixels), pixels = calloc(width * height, 4);
    [window orderOut:nil];
    window = [[NSWindow alloc] initWithContentRect:area styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO];
    window.releasedWhenClosed = NO;
    window.level = NSScreenSaverWindowLevel;
    window.colorSpace = NSColorSpace.sRGBColorSpace;
    window.contentView = [[Canvas alloc] initWithFrame:NSMakeRect(0, 0, area.size.width, area.size.height)];
    [window setFrame:area display:YES];
    [window orderFrontRegardless];
    fill(0, 0, (uint32_t)width, (uint32_t)height, a);
  } else if (!strcmp(what, "fill")) {
    fill(a, b, c, d, e);
  } else if (!strcmp(what, "pointer") || !strcmp(what, "away")) { // in points, or into the upper right corner of the main display
    if (*what == 'a') a = CGDisplayBounds(CGMainDisplayID()).size.width - 50, b = 10;
    CGEventRef move = CGEventCreateMouseEvent(NULL, kCGEventMouseMoved, CGPointMake(a, b), kCGMouseButtonLeft);
    CGEventPost(kCGHIDEventTap, move);
    CFRelease(move);
  } else if (!strcmp(what, "click")) { // in points, the first one from the right edge
    CGPoint there = CGPointMake(CGDisplayBounds(CGMainDisplayID()).size.width - a, b);
    for (CGEventType one = kCGEventLeftMouseDown; one <= kCGEventLeftMouseUp; one++) {
      CGEventRef click = CGEventCreateMouseEvent(NULL, one, there, kCGMouseButtonLeft);
      CGEventPost(kCGHIDEventTap, click);
      CFRelease(click);
      usleep(60000);
    }
  }
  printf("%s %zu %zu %u\n", what, width, height, under);
  fflush(stdout);
}

int main(void) {
  [NSApplication.sharedApplication setActivationPolicy:NSApplicationActivationPolicyAccessory];
  [NSNotificationCenter.defaultCenter addObserverForName:NSApplicationDidChangeScreenParametersNotification object:nil queue:nil
      usingBlock:^(NSNotification *is) { follow(); }];
  [NSThread detachNewThreadWithBlock:^{
    char order[200];
    while (fgets(order, sizeof order, stdin)) {
      char *one = order;
      dispatch_sync(dispatch_get_main_queue(), ^{ obey(one); });
    }
    exit(0);
  }];
  [NSApp run];
}
