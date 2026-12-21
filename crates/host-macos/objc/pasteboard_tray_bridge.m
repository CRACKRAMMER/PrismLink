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

/* ARC-retained box for bounded off-main-thread dispatch to the main queue so shutdown or
 * startup error unwind can NEVER AB-BA deadlock waiting for a stopped NSRunLoop. */
@interface PlMainSyncBox : NSObject
@property (nonatomic, strong) dispatch_semaphore_t sem;
@property (nonatomic, assign) int64_t changeCount;
@property (nonatomic, assign) int rc;
@property (nonatomic, assign) uint8_t *copyOut;
@property (nonatomic, assign) size_t lenOut;
@property (nonatomic, assign) BOOL callerDone;
@end

@implementation PlMainSyncBox
- (void)dealloc {
    if (_copyOut) {
        free(_copyOut);
        _copyOut = NULL;
    }
}
@end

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
    if ([NSThread isMainThread]) {
        @autoreleasepool {
            return (int64_t)[[NSPasteboard generalPasteboard] changeCount];
        }
    }
    PlMainSyncBox *box = [[PlMainSyncBox alloc] init];
    box.sem = dispatch_semaphore_create(0);
    box.changeCount = -1;
    dispatch_async(dispatch_get_main_queue(), ^{
        @autoreleasepool {
            box.changeCount = (int64_t)[[NSPasteboard generalPasteboard] changeCount];
        }
        dispatch_semaphore_signal(box.sem);
    });
    dispatch_time_t deadline = dispatch_time(DISPATCH_TIME_NOW, (int64_t)(300 * NSEC_PER_MSEC));
    if (dispatch_semaphore_wait(box.sem, deadline) != 0) {
        return -1;
    }
    return box.changeCount;
}

/* Read local UTF-8 text or PNG bytes from NSPasteboard on the main thread (thread-safe AppKit).
 * Caller frees returned buffer with free(). */
int pl_macos_pasteboard_read(const char *mime_type, uint8_t **out_data, size_t *out_len) {
    if (!mime_type || !out_data || !out_len) return -1;
    *out_data = NULL;
    *out_len = 0;
    NSString *mimeCopy = [NSString stringWithUTF8String:mime_type];
    if (!mimeCopy) return -1;

    PlMainSyncBox *box = [[PlMainSyncBox alloc] init];
    box.rc = -1;
    void (^work)(void) = ^{
        @autoreleasepool {
            NSPasteboard *pb = [NSPasteboard generalPasteboard];
            /* Mandatory sensitive clipboard filter (1Password / Bitwarden / Keychain / Universal Clipboard):
             * inspect top-level types AND every pasteboardItem case-insensitively. */
            NSMutableArray<NSString *> *allTypes = [NSMutableArray array];
            if ([pb types]) {
                [allTypes addObjectsFromArray:[pb types]];
            }
            for (NSPasteboardItem *pbItem in [pb pasteboardItems]) {
                if ([pbItem types]) {
                    [allTypes addObjectsFromArray:[pbItem types]];
                }
            }
            for (NSString *t in allTypes) {
                NSString *lt = [t lowercaseString];
                if ([lt isEqualToString:@"org.nspasteboard.concealedtype"] ||
                    [lt isEqualToString:@"org.nspasteboard.transienttype"] ||
                    [lt isEqualToString:@"org.nspasteboard.autogeneratedtype"] ||
                    [lt isEqualToString:@"de.petermaurer.transientpasteboardtype"] ||
                    [lt isEqualToString:@"com.apple.is-remote-clipboard"] ||
                    [lt isEqualToString:@"com.agilebits.onepassword"] ||
                    [lt isEqualToString:@"nspasteboardtypeconcealed"]) {
                    return;
                }
            }
            NSData *data = nil;
            if ([mimeCopy isEqualToString:@"image/png"]) {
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
            @synchronized(box) {
                if (box.callerDone) {
                    free(copy);
                } else {
                    box.copyOut = copy;
                    box.lenOut = data.length;
                    box.rc = 0;
                }
            }
        }
    };
    if ([NSThread isMainThread]) {
        work();
    } else {
        box.sem = dispatch_semaphore_create(0);
        dispatch_async(dispatch_get_main_queue(), ^{
            work();
            dispatch_semaphore_signal(box.sem);
        });
        dispatch_time_t deadline = dispatch_time(DISPATCH_TIME_NOW, (int64_t)(500 * NSEC_PER_MSEC));
        if (dispatch_semaphore_wait(box.sem, deadline) != 0) {
            @synchronized(box) {
                box.callerDone = YES;
                if (box.copyOut) {
                    free(box.copyOut);
                    box.copyOut = NULL;
                }
            }
            return -1;
        }
    }
    int rc = -1;
    @synchronized(box) {
        box.callerDone = YES;
        if (box.rc == 0 && box.copyOut) {
            *out_data = box.copyOut;
            *out_len = box.lenOut;
            box.copyOut = NULL;
            rc = 0;
        }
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
    PlMainSyncBox *box = [[PlMainSyncBox alloc] init];
    box.changeCount = -1;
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
                box.changeCount = (int64_t)[pb changeCount];
                if (cc_cb) {
                    cc_cb(userdata, box.changeCount);
                }
            } else {
                g_active_provider = nil;
                box.changeCount = (int64_t)[pb changeCount];
                if (cc_cb && userdata) {
                    cc_cb(userdata, box.changeCount);
                }
                if (release_fn && userdata) {
                    release_fn(userdata);
                }
            }
        }
    };
    if ([NSThread isMainThread]) {
        work();
        return box.changeCount;
    }
    box.sem = dispatch_semaphore_create(0);
    dispatch_async(dispatch_get_main_queue(), ^{
        work();
        dispatch_semaphore_signal(box.sem);
    });
    dispatch_time_t deadline = dispatch_time(DISPATCH_TIME_NOW, (int64_t)(500 * NSEC_PER_MSEC));
    if (dispatch_semaphore_wait(box.sem, deadline) != 0) {
        return -1;
    }
    return box.changeCount;
}

static volatile int32_t g_poweroff_requested = 0;
static id g_poweroff_observer = nil;

void pl_macos_install_poweroff_observer(void) {
    if (g_poweroff_observer != nil) return;
    @autoreleasepool {
        NSNotificationCenter *nc = [[NSWorkspace sharedWorkspace] notificationCenter];
        g_poweroff_observer = [nc addObserverForName:NSWorkspaceWillPowerOffNotification
                                              object:nil
                                               queue:nil
                                          usingBlock:^(NSNotification * _Nonnull note) {
                                              (void)note;
                                              g_poweroff_requested = 1;
                                          }];
    }
}

int32_t pl_macos_poweroff_requested(void) {
    return g_poweroff_requested;
}

/* Non-blocking AppKit NSRunLoop pump for macOS menu bar tray & NSPasteboard delegate delivery. */
void pl_macos_pump_runloop_once(double seconds) {
    @autoreleasepool {
        NSDate *until = [NSDate dateWithTimeIntervalSinceNow:(seconds > 0.0 ? seconds : 0.01)];
        [[NSRunLoop currentRunLoop] runMode:NSDefaultRunLoopMode beforeDate:until];
    }
}
