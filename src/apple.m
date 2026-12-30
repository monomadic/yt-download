#import <CoreMedia/CoreMedia.h>

// Let CoreMedia read the coded dimensions from the same SPS used for avcC/hvcC.
bool yt_dimensions(size_t count, const uint8_t *const *sets, const size_t *sizes,
                   int32_t *width, int32_t *height) {
    CMFormatDescriptionRef format = NULL;
    OSStatus status = count == 2
        ? CMVideoFormatDescriptionCreateFromH264ParameterSets(NULL, count, sets, sizes, 4, &format)
        : CMVideoFormatDescriptionCreateFromHEVCParameterSets(NULL, count, sets, sizes, 4, NULL, &format);
    if (status != noErr) return false;
    CMVideoDimensions size = CMVideoFormatDescriptionGetDimensions(format);
    CFRelease(format);
    *width = size.width;
    *height = size.height;
    return *width > 0 && *height > 0;
}

#ifdef PREVIEWS
#import <Foundation/Foundation.h>
#import <AVFoundation/AVFoundation.h>
#import <ImageIO/ImageIO.h>

static CGImageRef frame(NSURL *url, double seconds, size_t maxSize) {
    if (seconds < 0) {
        CGImageSourceRef source = CGImageSourceCreateWithURL((__bridge CFURLRef)url, NULL);
        if (!source) return NULL;
        NSDictionary *options = @{
            (__bridge NSString *)kCGImageSourceCreateThumbnailFromImageAlways: @YES,
            (__bridge NSString *)kCGImageSourceCreateThumbnailWithTransform: @YES,
            (__bridge NSString *)kCGImageSourceThumbnailMaxPixelSize: @(maxSize)
        };
        CGImageRef image = CGImageSourceCreateThumbnailAtIndex(source, 0, (__bridge CFDictionaryRef)options);
        CFRelease(source);
        return image;
    }
    AVURLAsset *asset = [AVURLAsset URLAssetWithURL:url options:@{ AVURLAssetAllowsCellularAccessKey:@NO }];
    AVAssetImageGenerator *generator = [[AVAssetImageGenerator alloc] initWithAsset:asset];
    generator.appliesPreferredTrackTransform = YES;
    generator.apertureMode = AVAssetImageGeneratorApertureModeCleanAperture;
    generator.maximumSize = CGSizeMake(maxSize, maxSize);
    // Synchronous on a background worker. No UI or player is created.
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    return [generator copyCGImageAtTime:CMTimeMakeWithSeconds(seconds, 600) actualTime:NULL error:NULL];
#pragma clang diagnostic pop
}

bool yt_preview(const char *path, double seconds, uint32_t *size, bool fill, uint8_t *pixels) {
    @autoreleasepool {
        NSURL *url = [NSURL fileURLWithPath:[NSString stringWithUTF8String:path]];
        CGImageRef image = frame(url, seconds, MAX(size[0], size[1]) * 2);
        if (!image) return false;
        double w = CGImageGetWidth(image), h = CGImageGetHeight(image);
        double sx = size[0] / w, sy = size[1] / h, scale = fill ? MAX(sx,sy) : MIN(sx,sy);
        if (!fill) {
            size[0] = MIN(size[0], MAX(1, round(w*scale)));
            size[1] = MIN(size[1], MAX(1, round(h*scale)));
        }
        CGColorSpaceRef rgb = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        CGContextRef ctx = CGBitmapContextCreate(pixels,size[0],size[1],8,4*size[0],rgb,
                                                kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big);
        CGColorSpaceRelease(rgb);
        if (ctx) {
            CGContextSetInterpolationQuality(ctx,kCGInterpolationHigh);
            CGContextDrawImage(ctx, CGRectMake((size[0]-w*scale)/2,(size[1]-h*scale)/2,w*scale,h*scale), image);
            CGContextRelease(ctx);
        }
        CGImageRelease(image);
        return ctx != NULL;
    }
}

bool yt_jpeg(const char *path, uint32_t w, uint32_t h, const uint8_t *pixels) {
    @autoreleasepool {
        NSURL *url = [NSURL fileURLWithPath:[NSString stringWithUTF8String:path]];
        CGImageDestinationRef dest = CGImageDestinationCreateWithURL((__bridge CFURLRef)url, CFSTR("public.jpeg"), 1, NULL);
        if (!dest) return false;
        CGColorSpaceRef rgb = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        CGDataProviderRef provider = CGDataProviderCreateWithData(NULL,pixels,(size_t)w*h*4,NULL);
        CGImageRef image = CGImageCreate(w,h,8,32,4*w,rgb,kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big,
                                         provider,NULL,false,kCGRenderingIntentDefault);
        bool ok = false;
        if (image) {
            CGImageDestinationAddImage(dest,image,NULL);
            ok = CGImageDestinationFinalize(dest);
            CGImageRelease(image);
        }
        CGDataProviderRelease(provider);
        CGColorSpaceRelease(rgb);
        CFRelease(dest);
        return ok;
    }
}
#endif
