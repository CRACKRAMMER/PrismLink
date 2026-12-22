#import <AppKit/AppKit.h>
#import <Foundation/Foundation.h>
#include <stddef.h>
#include <stdint.h>

void prismlink_macos_set_stream_app_icon(const uint8_t *png_bytes, size_t png_len);

void prismlink_macos_set_stream_app_icon(const uint8_t *png_bytes, size_t png_len) {
    /* Cap PNG payload at 16 MiB as a defense-in-depth allocation guard. */
    if (!png_bytes || png_len == 0 || png_len > (16u * 1024u * 1024u)) {
        return;
    }
    @autoreleasepool {
        NSData *data = [NSData dataWithBytes:png_bytes length:png_len];
        if (!data) {
            return;
        }
        NSImage *img = [[NSImage alloc] initWithData:data];
        if (!img) {
            return;
        }
        void (^applyIcon)(void) = ^{
            NSApplication *app = [NSApplication sharedApplication];
            if (app) {
                [app setApplicationIconImage:img];
            }
        };
        if ([NSThread isMainThread]) {
            applyIcon();
        } else {
            dispatch_async(dispatch_get_main_queue(), applyIcon);
        }
    }
}
