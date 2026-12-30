// Objective-C, not Rust: with `panic = "abort"` an exception that so much as
// passes through a Rust function ends the app, caught further up or not.

#import <Foundation/Foundation.h>
#import <objc/runtime.h>

/// Makes the methods that answer a page's request do nothing when `class_name`
/// raises an exception. Returns whether all of them were found.
bool revlc_ignore_late_answers(const char *class_name) {
    Class class = objc_getClass(class_name);
    SEL answers[] = {@selector(didReceiveResponse:), @selector(didReceiveData:), @selector(didFinish), @selector(didFailWithError:)};
    bool all = true;
    for (size_t i = 0; i < sizeof answers / sizeof *answers; i++) {
        SEL answer = answers[i];
        Method method = class_getInstanceMethod(class, answer);
        if (!method) {
            all = false;
            continue;
        }
        // `didFinish` has no argument: what's passed on for it is never read.
        void (*original)(id, SEL, void *) = (void (*)(id, SEL, void *))method_getImplementation(method);
        method_setImplementation(method, imp_implementationWithBlock(^(id task, void *argument) {
            @try {
                original(task, answer, argument);
            } @catch (NSException *exception) {
                // Nobody waits for this answer any more.
            }
        }));
    }
    return all;
}
