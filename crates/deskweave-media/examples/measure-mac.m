// SPDX-License-Identifier: GPL-3.0-only
//
// Draws program text in colours over the whole main display, for `measure-mac.sh`: <rest|type|scroll|move>. The text is
// that of `measure.sh`. With `move` a smaller one moves over a large one that rests.
#import <AppKit/AppKit.h>

static NSString *what;

static uint32_t dice(uint32_t below) {
  static uint32_t state = 5;
  state ^= state << 13, state ^= state >> 17, state ^= state << 5;
  return state % below;
}

static NSAttributedString *line(void) {
  static int number;
  static NSArray *words, *colours;
  if (!words) {
    words = [@"let match return state picture number window changed offset while screen buffer tile width" componentsSeparatedByString:@" "];
    colours = @[ NSColor.redColor, NSColor.blueColor, NSColor.purpleColor, NSColor.brownColor, NSColor.blackColor, NSColor.orangeColor ];
  }
  NSDictionary *font = @{NSFontAttributeName : [NSFont monospacedSystemFontOfSize:12 weight:NSFontWeightRegular]};
  NSString *start = [NSString stringWithFormat:@"%5d %*s", ++number, (int)dice(4) * 4, ""];
  NSMutableAttributedString *all = [[NSMutableAttributedString alloc] initWithString:start attributes:font];
  for (uint32_t i = dice(17) + 2; i > 0; i--) {
    NSMutableDictionary *how = [font mutableCopy];
    how[NSForegroundColorAttributeName] = colours[dice(6)];
    NSString *word = [words[dice((uint32_t)words.count)] stringByAppendingString:@" "];
    [all appendAttributedString:[[NSAttributedString alloc] initWithString:word attributes:how]];
  }
  return all;
}

@interface Text : NSView
@property NSMutableArray<NSAttributedString *> *lines;
@end
@implementation Text
- (BOOL)isFlipped {
  return YES;
}
- (void)drawRect:(NSRect)dirty {
  [NSColor.whiteColor setFill];
  NSRectFill(dirty);
  for (NSUInteger i = 0; i < self.lines.count; i++) {
    NSRect place = NSMakeRect(4, i * 16.0, self.bounds.size.width, 16);
    if (NSIntersectsRect(place, dirty)) [self.lines[i] drawAtPoint:place.origin];
  }
}
@end

static NSWindow *text(NSRect area) {
  NSWindow *window = [[NSWindow alloc] initWithContentRect:area styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO];
  window.releasedWhenClosed = NO;
  window.level = NSScreenSaverWindowLevel;
  Text *view = [[Text alloc] initWithFrame:NSMakeRect(0, 0, area.size.width, area.size.height)];
  view.lines = [NSMutableArray new];
  for (int i = 0; i < area.size.height / 16; i++) [view.lines addObject:line()];
  window.contentView = view;
  [window orderFrontRegardless];
  return window;
}

int main(int count, char **words) {
  if (count != 2) return 2;
  what = @(words[1]);
  [NSApplication.sharedApplication setActivationPolicy:NSApplicationActivationPolicyAccessory];
  NSRect all = NSScreen.screens[0].frame;
  NSWindow *window = text(all);
  if ([what isEqual:@"move"]) window = text(NSMakeRect(50, 300, 800, 600));
  Text *view = window.contentView;
  __block int at = 0;
  [NSTimer scheduledTimerWithTimeInterval:1 / 30.0 repeats:YES block:^(NSTimer *timer) {
    at++;
    if ([what isEqual:@"scroll"]) {
      [view.lines removeObjectsInRange:NSMakeRange(0, 3)];
      for (int i = 0; i < 3; i++) [view.lines addObject:line()];
      view.needsDisplay = YES;
    } else if ([what isEqual:@"type"]) {
      NSMutableAttributedString *here = [view.lines[20] mutableCopy];
      if (at % 100 == 0) [here deleteCharactersInRange:NSMakeRange(6, here.length - 6)];
      NSDictionary *how = [here attributesAtIndex:0 effectiveRange:NULL];
      NSString *key = [NSString stringWithFormat:@"%c", "abcdefgh   "[dice(11)]];
      [here appendAttributedString:[[NSAttributedString alloc] initWithString:key attributes:how]];
      view.lines[20] = here;
      [view setNeedsDisplayInRect:NSMakeRect(0, 20 * 16, all.size.width, 16)];
    } else if ([what isEqual:@"move"]) {
      [window setFrameOrigin:NSMakePoint(50 + at * 7 % 900, 100 + at * 3 % 300)];
    } else {
      [timer invalidate];
    }
  }];
  [NSApp run];
}
