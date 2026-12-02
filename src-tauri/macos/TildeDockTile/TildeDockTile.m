#import <Cocoa/Cocoa.h>

static NSString *const kIconChangedNotification = @"com.tailaiying.tilde.iconChanged";

@interface TildeDockTilePlugIn : NSObject <NSDockTilePlugIn>
@property (nonatomic, strong) NSDockTile *dockTile;
@end

@implementation TildeDockTilePlugIn

- (NSString *)iconPath {
    NSString *home = NSHomeDirectory();
    NSString *tildeDir = [home stringByAppendingPathComponent:@".tilde"];
    NSString *primary = [tildeDir stringByAppendingPathComponent:@"dock-icon.png"];
    NSFileManager *fm = [NSFileManager defaultManager];
    if ([fm fileExistsAtPath:primary]) {
        return primary;
    }
    BOOL isDir = NO;
    if (![fm fileExistsAtPath:tildeDir isDirectory:&isDir] || !isDir) {
        NSString *legacy = [home stringByAppendingPathComponent:@".harness/dock-icon.png"];
        if ([fm fileExistsAtPath:legacy]) {
            return legacy;
        }
    }
    return primary;
}

- (void)refresh {
    NSDockTile *tile = self.dockTile;
    if (!tile) return;
    NSImage *image = [[NSImage alloc] initWithContentsOfFile:[self iconPath]];
    if (image) {
        NSSize size = tile.size;
        if (size.width <= 0 || size.height <= 0) {
            size = NSMakeSize(128.0, 128.0);
        }
        NSImageView *view = [[NSImageView alloc] initWithFrame:NSMakeRect(0, 0, size.width, size.height)];
        view.imageScaling = NSImageScaleProportionallyUpOrDown;
        view.image = image;
        tile.contentView = view;
    } else {
        tile.contentView = nil;
    }
    [tile display];
}

- (void)handleIconChanged:(NSNotification *)note {
    (void)note;
    dispatch_async(dispatch_get_main_queue(), ^{
        [self refresh];
    });
}

- (void)setDockTile:(NSDockTile *)dockTile {
    NSDistributedNotificationCenter *center = [NSDistributedNotificationCenter defaultCenter];
    [center removeObserver:self name:kIconChangedNotification object:nil];
    _dockTile = dockTile;
    if (dockTile) {
        [center addObserver:self
                   selector:@selector(handleIconChanged:)
                       name:kIconChangedNotification
                     object:nil
         suspensionBehavior:NSNotificationSuspensionBehaviorDeliverImmediately];
        [self refresh];
    }
}

- (void)dealloc {
    [[NSDistributedNotificationCenter defaultCenter] removeObserver:self];
}

@end
