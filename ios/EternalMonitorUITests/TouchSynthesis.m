#import "TouchSynthesis.h"
#import <UIKit/UIKit.h>

// XCTest exposes taps with multiple touches but no public two-finger swipe.
// Declare only the runtime selectors used to drive actual UIKit touch events.
@interface NSObject (EMTouchEvents)
- (id)initForTouchAtPoint:(CGPoint)point offset:(double)offset;
- (void)moveToPoint:(CGPoint)point atOffset:(double)offset;
- (void)liftUpAtOffset:(double)offset;
- (id)initWithName:(NSString *)name interfaceOrientation:(NSInteger)orientation;
- (void)addPointerEventPath:(id)path;
- (id)eventSynthesizer;
- (void)synthesizeEvent:(id)record completion:(void (^)(BOOL, NSError *))completion;
@end

void EMSwipeTwoFingers(CGPoint start, CGFloat distance,
                      void (^completion)(BOOL, NSError *)) {
    Class pathClass = NSClassFromString(@"XCPointerEventPath");
    Class recordClass = NSClassFromString(@"XCSynthesizedEventRecord");
    if (![pathClass instancesRespondToSelector:@selector(initForTouchAtPoint:offset:)] ||
        ![recordClass instancesRespondToSelector:@selector(initWithName:interfaceOrientation:)] ||
        ![XCUIDevice.sharedDevice respondsToSelector:@selector(eventSynthesizer)]) {
        completion(NO, [NSError errorWithDomain:@"EMTouchSynthesis" code:1 userInfo:@{
            NSLocalizedDescriptionKey: @"This XCTest runtime cannot synthesize two touch paths"}]);
        return;
    }
    id record = [[recordClass alloc] initWithName:@"Two-finger upward scroll"
                           interfaceOrientation:UIInterfaceOrientationPortrait];
    for (NSInteger finger = 0; finger < 2; finger++) {
        CGPoint point = CGPointMake(start.x + (finger == 0 ? -20 : 20), start.y);
        id path = [[pathClass alloc] initForTouchAtPoint:point offset:0];
        for (NSInteger step = 1; step <= 6; step++) {
            [path moveToPoint:CGPointMake(point.x, point.y - distance * step / 6)
                    atOffset:step * 0.1];
        }
        [path liftUpAtOffset:0.7];
        [record addPointerEventPath:path];
    }
    [[XCUIDevice.sharedDevice eventSynthesizer] synthesizeEvent:record completion:completion];
}

static void EMPressFingers(NSString *name, NSArray<NSValue *> *points, NSTimeInterval seconds,
                           void (^completion)(BOOL, NSError *)) {
    Class pathClass = NSClassFromString(@"XCPointerEventPath");
    Class recordClass = NSClassFromString(@"XCSynthesizedEventRecord");
    if (![pathClass instancesRespondToSelector:@selector(initForTouchAtPoint:offset:)] ||
        ![recordClass instancesRespondToSelector:@selector(initWithName:interfaceOrientation:)] ||
        ![XCUIDevice.sharedDevice respondsToSelector:@selector(eventSynthesizer)]) {
        completion(NO, [NSError errorWithDomain:@"EMTouchSynthesis" code:1 userInfo:@{
            NSLocalizedDescriptionKey: @"This XCTest runtime cannot synthesize touches"}]);
        return;
    }
    id record = [[recordClass alloc] initWithName:name
                           interfaceOrientation:UIInterfaceOrientationPortrait];
    for (NSValue *point in points) {
        id path = [[pathClass alloc] initForTouchAtPoint:point.CGPointValue offset:0];
        [path liftUpAtOffset:seconds];
        [record addPointerEventPath:path];
    }
    [[XCUIDevice.sharedDevice eventSynthesizer] synthesizeEvent:record completion:completion];
}

void EMTapFingers(NSArray<NSValue *> *points,
                  void (^completion)(BOOL, NSError *)) {
    EMPressFingers(@"Multi-finger tap", points, 0.1, completion);
}

void EMHoldFinger(CGPoint point, NSTimeInterval seconds,
                  void (^completion)(BOOL, NSError *)) {
    EMPressFingers(@"Held finger", @[[NSValue valueWithCGPoint:point]], seconds, completion);
}
