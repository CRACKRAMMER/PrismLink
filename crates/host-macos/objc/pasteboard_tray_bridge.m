/*
 * PrismLink macOS NSPasteboard (delayed-rendering NSPasteboardItemDataProvider + changeCount polling)
 * and AppKit NSRunLoop non-blocking event pump for menu bar tray integration.
 */

#import <AppKit/AppKit.h>
#import <Foundation/Foundation.h>

#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef int (*PlMacLazyFetchFn)(
    void *userdata,
    const char *mime_type,
    uint8_t **out_buf,
    size_t *out_len
);

typedef void (*PlMacFreeBufFn)(uint8_t *buf, size_t len);
typedef void (*PlMacReleaseUserdataFn)(void *userdata);
typedef void (*PlMacChangeCountUpdatedFn)(void *userdata, int64_t change_count);

@interface PlPasteboardLazyProvider : NSObject <NSPasteboardItemDataProvider>
@property (nonatomic, assign) PlMacLazyFetchFn fetchFn;
@property (nonatomic, assign) PlMacFreeBufFn freeFn;
@property (nonatomic, assign) PlMacReleaseUserdataFn releaseFn;
@property (nonatomic, assign) void *userdata;
@end

@implementation PlPasteboardLazyProvider
- (void)dealloc {
    if (self.releaseFn && self.userdata) {
        self.releaseFn(self.userdata);
        self.userdata = NULL;
    }
}

- (void)pasteboard:(NSPasteboard *)pasteboard item:(NSPasteboardItem *)item provideDataForType:(NSPasteboardType)type {
    (void)pasteboard;
    if (!self.fetchFn || !self.userdata) return;
    const char *mime = NULL;
    if ([type isEqualToString:NSPasteboardTypeString]) {
        mime = "text/plain;charset=utf-8";
    } else if ([type isEqualToString:NSPasteboardTypePNG]) {
        mime = "image/png";
    } else {
        return;
    }
    uint8_t *buf = NULL;
    size_t len = 0;
    if (self.fetchFn(self.userdata, mime, &buf, &len) == 0 && buf && len > 0) {
        NSData *data = [NSData dataWithBytes:buf length:len];
        [item setData:data forType:type];
        if (self.freeFn) {
            self.freeFn(buf, len);
        }
    }
}
@end

static PlPasteboardLazyProvider *g_active_provider = nil;

void pl_macos_pasteboard_clear_provider(void) {
    void (^work)(void) = ^{
        g_active_provider = nil;
    };
    if ([NSThread isMainThread]) {
        work();
    } else {
        /* Async clear prevents shutdown deadlock if main thread is tearing down (Audit #14). */
        dispatch_async(dispatch_get_main_queue(), work);
    }
}

int64_t pl_macos_pasteboard_change_count(void) {
    __block int64_t count = 0;
    void (^work)(void) = ^{
        @autoreleasepool {
            count = (int64_t)[[NSPasteboard generalPasteboard] changeCount];
        }
    };
    if ([NSThread isMainThread]) {
        work();
    } else {
        dispatch_sync(dispatch_get_main_queue(), work);
    }
    return count;
}

/* Read local UTF-8 text or PNG bytes from NSPasteboard on the main thread (thread-safe AppKit).
 * Caller frees returned buffer with free(). */
int pl_macos_pasteboard_read(const char *mime_type, uint8_t **out_data, size_t *out_len) {
    if (!mime_type || !out_data || !out_len) return -1;
    *out_data = NULL;
    *out_len = 0;
    __block int rc = -1;
    __block uint8_t *copyOut = NULL;
    __block size_t lenOut = 0;
    void (^work)(void) = ^{
        @autoreleasepool {
            NSPasteboard *pb = [NSPasteboard generalPasteboard];
            NSData *data = nil;
            if (strcmp(mime_type, "image/png") == 0) {
                data = [pb dataForType:NSPasteboardTypePNG];
            } else {
                NSString *str = [pb stringForType:NSPasteboardTypeString];
                if (str) {
                    data = [str dataUsingEncoding:NSUTF8StringEncoding];
                }
            }
            if (!data || data.length == 0) return;
            uint8_t *copy = (uint8_t *)malloc(data.length);
            if (!copy) return;
            memcpy(copy, data.bytes, data.length);
            copyOut = copy;
            lenOut = data.length;
            rc = 0;
        }
    };
    if ([NSThread isMainThread]) {
        work();
    } else {
        dispatch_sync(dispatch_get_main_queue(), work);
    }
    if (rc == 0) {
        *out_data = copyOut;
        *out_len = lenOut;
    }
    return rc;
}

/* Register delayed-rendering NSPasteboardItemDataProvider on the main thread (zero payload until paste). */
int64_t pl_macos_pasteboard_advertise_lazy(
    int offer_utf8,
    int offer_png,
    PlMacLazyFetchFn fetch_fn,
    PlMacFreeBufFn free_fn,
    PlMacReleaseUserdataFn release_fn,
    PlMacChangeCountUpdatedFn cc_cb,
    void *userdata
) {
    __block int64_t newCount = 0;
    void (^work)(void) = ^{
        @autoreleasepool {
            NSPasteboard *pb = [NSPasteboard generalPasteboard];
            [pb clearContents];
            NSMutableArray<NSPasteboardType> *types = [NSMutableArray array];
            if (offer_utf8) [types addObject:NSPasteboardTypeString];
            if (offer_png) [types addObject:NSPasteboardTypePNG];
            if (types.count > 0) {
                PlPasteboardLazyProvider *prov = [[PlPasteboardLazyProvider alloc] init];
                prov.fetchFn = fetch_fn;
                prov.freeFn = free_fn;
                prov.releaseFn = release_fn;
                prov.userdata = userdata;
                g_active_provider = prov;
                NSPasteboardItem *item = [[NSPasteboardItem alloc] init];
                [item setDataProvider:prov forTypes:types];
                [pb writeObjects:@[item]];
                newCount = (int64_t)[pb changeCount];
                if (cc_cb) {
                    cc_cb(userdata, newCount);
                }
            } else {
                g_active_provider = nil;
                newCount = (int64_t)[pb changeCount];
                if (cc_cb && userdata) {
                    cc_cb(userdata, newCount);
                }
                if (release_fn && userdata) {
                    release_fn(userdata);
                }
            }
        }
    };
    if ([NSThread isMainThread]) {
        work();
    } else {
        dispatch_sync(dispatch_get_main_queue(), work);
    }
    return newCount;
}

/* Non-blocking AppKit NSRunLoop pump for macOS menu bar tray & NSPasteboard delegate delivery. */
void pl_macos_pump_runloop_once(double seconds) {
    @autoreleasepool {
        NSDate *until = [NSDate dateWithTimeIntervalSinceNow:(seconds > 0.0 ? seconds : 0.01)];
        [[NSRunLoop currentRunLoop] runMode:NSDefaultRunLoopMode beforeDate:until];
    }
}
