#import <CoreFoundation/CoreFoundation.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <Foundation/Foundation.h>
#import <VideoToolbox/VideoToolbox.h>

#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

void ad_mac_vt_free(void *p) {
    free(p);
}

// ---------------------------------------------------------------------------
// VideoToolbox H.264 Encoder (BGRA -> Annex-B)
// ---------------------------------------------------------------------------

typedef struct {
    VTCompressionSessionRef session;
    uint32_t width;
    uint32_t height;
    uint32_t fps;
    uint32_t bitrate_bps;
    uint64_t frame_idx;
    uint8_t *out_buf;
    size_t out_len;
    size_t out_cap;
    int32_t last_status;
} ADMacH264Encoder;

static void ad_enc_append(ADMacH264Encoder *ctx, const uint8_t *data, size_t len) {
    if (!data || len == 0) {
        return;
    }
    size_t need = ctx->out_len + len;
    if (ctx->out_cap < need) {
        size_t new_cap = need * 2;
        if (new_cap < 65536) new_cap = 65536;
        uint8_t *nb = (uint8_t *)realloc(ctx->out_buf, new_cap);
        if (!nb) {
            ctx->last_status = -1;
            return;
        }
        ctx->out_buf = nb;
        ctx->out_cap = new_cap;
    }
    memcpy(ctx->out_buf + ctx->out_len, data, len);
    ctx->out_len += len;
}

static void ad_enc_append_start_code(ADMacH264Encoder *ctx) {
    static const uint8_t sc[4] = {0, 0, 0, 1};
    ad_enc_append(ctx, sc, 4);
}

static void ad_vt_encode_callback(
    void *outputCallbackRefCon,
    void *sourceFrameRefCon,
    OSStatus status,
    VTEncodeInfoFlags infoFlags,
    CMSampleBufferRef sampleBuffer
) {
    (void)sourceFrameRefCon;
    (void)infoFlags;
    ADMacH264Encoder *ctx = (ADMacH264Encoder *)outputCallbackRefCon;
    if (!ctx) {
        return;
    }
    if (status != noErr || !sampleBuffer || !CMSampleBufferDataIsReady(sampleBuffer)) {
        ctx->last_status = -1;
        return;
    }

    bool is_keyframe = false;
    CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, false);
    if (attachments && CFArrayGetCount(attachments) > 0) {
        CFDictionaryRef att = (CFDictionaryRef)CFArrayGetValueAtIndex(attachments, 0);
        is_keyframe = !CFDictionaryContainsKey(att, kCMSampleAttachmentKey_NotSync);
    } else {
        is_keyframe = true;
    }

    if (is_keyframe) {
        CMFormatDescriptionRef fmt = CMSampleBufferGetFormatDescription(sampleBuffer);
        if (fmt) {
            size_t ps_count = 0;
            int nal_hdr = 4;
            CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fmt, 0, NULL, NULL, &ps_count, &nal_hdr);
            for (size_t i = 0; i < ps_count; i++) {
                const uint8_t *ps_ptr = NULL;
                size_t ps_size = 0;
                if (CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                        fmt, i, &ps_ptr, &ps_size, NULL, NULL) == noErr &&
                    ps_ptr && ps_size > 0) {
                    ad_enc_append_start_code(ctx);
                    ad_enc_append(ctx, ps_ptr, ps_size);
                }
            }
        }
    }

    CMBlockBufferRef block = CMSampleBufferGetDataBuffer(sampleBuffer);
    if (!block) {
        return;
    }
    size_t total_len = CMBlockBufferGetDataLength(block);
    if (total_len == 0) {
        return;
    }

    uint8_t *heap_copy = NULL;
    char *raw_ptr = NULL;
    size_t len_at_offset = 0;
    const uint8_t *avcc = NULL;
    if (CMBlockBufferGetDataPointer(block, 0, &len_at_offset, &total_len, &raw_ptr) == kCMBlockBufferNoErr &&
        raw_ptr && len_at_offset == total_len) {
        avcc = (const uint8_t *)raw_ptr;
    } else {
        heap_copy = (uint8_t *)malloc(total_len);
        if (!heap_copy) {
            ctx->last_status = -1;
            return;
        }
        if (CMBlockBufferCopyDataBytes(block, 0, total_len, heap_copy) != kCMBlockBufferNoErr) {
            free(heap_copy);
            ctx->last_status = -1;
            return;
        }
        avcc = heap_copy;
    }

    size_t off = 0;
    while (off + 4 <= total_len) {
        uint32_t nal_len = ((uint32_t)avcc[off] << 24) |
                           ((uint32_t)avcc[off + 1] << 16) |
                           ((uint32_t)avcc[off + 2] << 8) |
                           (uint32_t)avcc[off + 3];
        off += 4;
        if (nal_len == 0 || off + nal_len > total_len) {
            break;
        }
        ad_enc_append_start_code(ctx);
        ad_enc_append(ctx, avcc + off, nal_len);
        off += nal_len;
    }

    free(heap_copy);
}

void *ad_mac_h264_enc_create(
    uint32_t width,
    uint32_t height,
    uint32_t fps,
    uint32_t bitrate_bps,
    bool allow_hw,
    bool allow_sw,
    bool *out_is_hw
) {
    @autoreleasepool {
        uint32_t w = width & ~1u;
        uint32_t h = height & ~1u;
        if (w < 2 || h < 2 || (!allow_hw && !allow_sw)) {
            return NULL;
        }
        if (fps == 0) fps = 30;
        if (bitrate_bps < 100000) bitrate_bps = 100000;

        ADMacH264Encoder *ctx = (ADMacH264Encoder *)calloc(1, sizeof(ADMacH264Encoder));
        if (!ctx) {
            return NULL;
        }
        ctx->width = w;
        ctx->height = h;
        ctx->fps = fps;
        ctx->bitrate_bps = bitrate_bps;

        NSMutableDictionary *enc_spec = [NSMutableDictionary dictionary];
        if (allow_hw) {
            enc_spec[(id)kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder] = @YES;
            if (!allow_sw) {
                enc_spec[(id)kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder] = @YES;
            }
        } else {
            enc_spec[(id)kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder] = @NO;
        }

        NSDictionary *src_attrs = @{
            (id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_32BGRA),
            (id)kCVPixelBufferWidthKey : @(w),
            (id)kCVPixelBufferHeightKey : @(h),
        };

        VTCompressionSessionRef session = NULL;
        OSStatus st = VTCompressionSessionCreate(
            NULL,
            (int32_t)w,
            (int32_t)h,
            kCMVideoCodecType_H264,
            (__bridge CFDictionaryRef)enc_spec,
            (__bridge CFDictionaryRef)src_attrs,
            NULL,
            ad_vt_encode_callback,
            ctx,
            &session
        );
        if (st != noErr || !session) {
            free(ctx);
            return NULL;
        }

        VTSessionSetProperty(session, kVTCompressionPropertyKey_RealTime, kCFBooleanTrue);
        VTSessionSetProperty(session, kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse);
        VTSessionSetProperty(session, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_High_AutoLevel);

        int32_t br = (int32_t)bitrate_bps;
        CFNumberRef br_num = CFNumberCreate(NULL, kCFNumberSInt32Type, &br);
        if (br_num) {
            VTSessionSetProperty(session, kVTCompressionPropertyKey_AverageBitRate, br_num);
            CFRelease(br_num);
        }
        int32_t kf_interval = (int32_t)(fps * 2);
        CFNumberRef kf_num = CFNumberCreate(NULL, kCFNumberSInt32Type, &kf_interval);
        if (kf_num) {
            VTSessionSetProperty(session, kVTCompressionPropertyKey_MaxKeyFrameInterval, kf_num);
            CFRelease(kf_num);
        }
        int32_t fps_i = (int32_t)fps;
        CFNumberRef fps_num = CFNumberCreate(NULL, kCFNumberSInt32Type, &fps_i);
        if (fps_num) {
            VTSessionSetProperty(session, kVTCompressionPropertyKey_ExpectedFrameRate, fps_num);
            CFRelease(fps_num);
        }

        bool is_hw = allow_hw;
        CFBooleanRef hw_val = NULL;
        if (VTSessionCopyProperty(
                session,
                kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder,
                NULL,
                &hw_val) == noErr &&
            hw_val) {
            is_hw = CFBooleanGetValue(hw_val) ? true : false;
            CFRelease(hw_val);
        }
        if (out_is_hw) {
            *out_is_hw = is_hw;
        }

        VTCompressionSessionPrepareToEncodeFrames(session);
        ctx->session = session;
        return (void *)ctx;
    }
}

void ad_mac_h264_enc_set_bitrate(void *enc_ptr, uint32_t bitrate_bps) {
    ADMacH264Encoder *ctx = (ADMacH264Encoder *)enc_ptr;
    if (!ctx || !ctx->session) {
        return;
    }
    ctx->bitrate_bps = bitrate_bps;
    int32_t br = (int32_t)bitrate_bps;
    CFNumberRef br_num = CFNumberCreate(NULL, kCFNumberSInt32Type, &br);
    if (br_num) {
        VTSessionSetProperty(ctx->session, kVTCompressionPropertyKey_AverageBitRate, br_num);
        CFRelease(br_num);
    }
}

int32_t ad_mac_h264_enc_encode_bgra(
    void *enc_ptr,
    const uint8_t *bgra,
    uint32_t w,
    uint32_t h,
    bool force_keyframe,
    uint8_t **out_data,
    size_t *out_len
) {
    @autoreleasepool {
        ADMacH264Encoder *ctx = (ADMacH264Encoder *)enc_ptr;
        if (!ctx || !ctx->session || !bgra || !out_data || !out_len) {
            return -1;
        }
        *out_data = NULL;
        *out_len = 0;

        uint32_t cw = (w & ~1u);
        uint32_t ch = (h & ~1u);
        if (cw < 2 || ch < 2 || (size_t)w * (size_t)h * 4 == 0) {
            return -1;
        }
        uint32_t copy_w = cw < ctx->width ? cw : ctx->width;
        uint32_t copy_h = ch < ctx->height ? ch : ctx->height;

        CVPixelBufferRef pb = NULL;
        CVPixelBufferPoolRef pool = VTCompressionSessionGetPixelBufferPool(ctx->session);
        CVReturn cv_rc = kCVReturnError;
        if (pool) {
            cv_rc = CVPixelBufferPoolCreatePixelBuffer(NULL, pool, &pb);
        }
        if (cv_rc != kCVReturnSuccess || !pb) {
            cv_rc = CVPixelBufferCreate(
                NULL,
                ctx->width,
                ctx->height,
                kCVPixelFormatType_32BGRA,
                NULL,
                &pb
            );
        }
        if (cv_rc != kCVReturnSuccess || !pb) {
            return -1;
        }

        if (CVPixelBufferLockBaseAddress(pb, 0) != kCVReturnSuccess) {
            CVPixelBufferRelease(pb);
            return -1;
        }
        uint8_t *dst = (uint8_t *)CVPixelBufferGetBaseAddress(pb);
        size_t dst_bpr = CVPixelBufferGetBytesPerRow(pb);
        size_t src_bpr = (size_t)w * 4;
        size_t row_bytes = (size_t)copy_w * 4;
        if (dst) {
            for (uint32_t y = 0; y < copy_h; y++) {
                memcpy(dst + (size_t)y * dst_bpr, bgra + (size_t)y * src_bpr, row_bytes);
            }
        }
        CVPixelBufferUnlockBaseAddress(pb, 0);

        NSDictionary *frame_props = nil;
        if (force_keyframe) {
            frame_props = @{ (id)kVTEncodeFrameOptionKey_ForceKeyFrame : @YES };
        }

        ctx->out_len = 0;
        ctx->last_status = 0;
        CMTime pts = CMTimeMake((int64_t)ctx->frame_idx, (int32_t)ctx->fps);
        CMTime dur = CMTimeMake(1, (int32_t)ctx->fps);
        ctx->frame_idx += 1;

        OSStatus st = VTCompressionSessionEncodeFrame(
            ctx->session,
            pb,
            pts,
            dur,
            (__bridge CFDictionaryRef)frame_props,
            NULL,
            NULL
        );
        CVPixelBufferRelease(pb);
        if (st != noErr) {
            return -1;
        }
        st = VTCompressionSessionCompleteFrames(ctx->session, pts);
        if (st != noErr || ctx->last_status != 0) {
            return -1;
        }
        if (ctx->out_len == 0) {
            return 0;
        }
        uint8_t *copy = (uint8_t *)malloc(ctx->out_len);
        if (!copy) {
            return -1;
        }
        memcpy(copy, ctx->out_buf, ctx->out_len);
        *out_data = copy;
        *out_len = ctx->out_len;
        return 1;
    }
}

void ad_mac_h264_enc_destroy(void *enc_ptr) {
    ADMacH264Encoder *ctx = (ADMacH264Encoder *)enc_ptr;
    if (!ctx) {
        return;
    }
    if (ctx->session) {
        VTCompressionSessionInvalidate(ctx->session);
        CFRelease(ctx->session);
        ctx->session = NULL;
    }
    free(ctx->out_buf);
    ctx->out_buf = NULL;
    free(ctx);
}

// ---------------------------------------------------------------------------
// VideoToolbox H.264 Decoder (Annex-B -> BGRA)
// ---------------------------------------------------------------------------

typedef struct {
    VTDecompressionSessionRef session;
    CMVideoFormatDescriptionRef fmt;
    uint8_t *sps;
    size_t sps_len;
    uint8_t *pps;
    size_t pps_len;
    uint8_t *frame_buf;
    size_t frame_cap;
    uint32_t frame_w;
    uint32_t frame_h;
    bool has_frame;
    OSStatus decode_status;
} ADMacH264Decoder;

static void ad_vt_decode_callback(
    void *decompressionOutputRefCon,
    void *sourceFrameRefCon,
    OSStatus status,
    VTDecodeInfoFlags infoFlags,
    CVImageBufferRef imageBuffer,
    CMTime presentationTimeStamp,
    CMTime presentationDuration
) {
    (void)sourceFrameRefCon;
    (void)infoFlags;
    (void)presentationTimeStamp;
    (void)presentationDuration;
    ADMacH264Decoder *ctx = (ADMacH264Decoder *)decompressionOutputRefCon;
    if (!ctx) {
        return;
    }
    if (status != noErr || !imageBuffer) {
        ctx->decode_status = status;
        return;
    }
    if (CVPixelBufferLockBaseAddress(imageBuffer, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
        return;
    }
    size_t w = CVPixelBufferGetWidth(imageBuffer);
    size_t h = CVPixelBufferGetHeight(imageBuffer);
    size_t bpr = CVPixelBufferGetBytesPerRow(imageBuffer);
    const uint8_t *src = (const uint8_t *)CVPixelBufferGetBaseAddress(imageBuffer);
    if (src && w > 0 && h > 0) {
        size_t row_bytes = w * 4;
        size_t needed = row_bytes * h;
        if (ctx->frame_cap < needed) {
            uint8_t *nb = (uint8_t *)realloc(ctx->frame_buf, needed);
            if (nb) {
                ctx->frame_buf = nb;
                ctx->frame_cap = needed;
            }
        }
        if (ctx->frame_buf && ctx->frame_cap >= needed) {
            for (size_t y = 0; y < h; y++) {
                memcpy(ctx->frame_buf + y * row_bytes, src + y * bpr, row_bytes);
            }
            ctx->frame_w = (uint32_t)w;
            ctx->frame_h = (uint32_t)h;
            ctx->has_frame = true;
            ctx->decode_status = noErr;
        }
    }
    CVPixelBufferUnlockBaseAddress(imageBuffer, kCVPixelBufferLock_ReadOnly);
}

static void ad_dec_reset_session(ADMacH264Decoder *ctx) {
    if (ctx->session) {
        VTDecompressionSessionInvalidate(ctx->session);
        CFRelease(ctx->session);
        ctx->session = NULL;
    }
    if (ctx->fmt) {
        CFRelease(ctx->fmt);
        ctx->fmt = NULL;
    }
}

static bool ad_dec_rebuild_session(ADMacH264Decoder *ctx) {
    if (!ctx->sps || ctx->sps_len == 0 || !ctx->pps || ctx->pps_len == 0) {
        return false;
    }
    ad_dec_reset_session(ctx);

    const uint8_t *const ptrs[2] = {ctx->sps, ctx->pps};
    const size_t sizes[2] = {ctx->sps_len, ctx->pps_len};
    CMVideoFormatDescriptionRef fmt = NULL;
    OSStatus st = CMVideoFormatDescriptionCreateFromH264ParameterSets(
        NULL, 2, ptrs, sizes, 4, &fmt
    );
    if (st != noErr || !fmt) {
        return false;
    }

    NSDictionary *dst_attrs = @{
        (id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_32BGRA),
    };
    VTDecompressionOutputCallbackRecord cb;
    cb.decompressionOutputCallback = ad_vt_decode_callback;
    cb.decompressionOutputRefCon = ctx;

    VTDecompressionSessionRef session = NULL;
    st = VTDecompressionSessionCreate(
        NULL,
        fmt,
        NULL,
        (__bridge CFDictionaryRef)dst_attrs,
        &cb,
        &session
    );
    if (st != noErr || !session) {
        CFRelease(fmt);
        return false;
    }
    VTSessionSetProperty(session, kVTDecompressionPropertyKey_RealTime, kCFBooleanTrue);
    ctx->fmt = fmt;
    ctx->session = session;
    return true;
}

static size_t ad_find_start_code(const uint8_t *buf, size_t len, size_t from, size_t *sc_len) {
    for (size_t i = from; i + 2 < len; i++) {
        if (buf[i] == 0 && buf[i + 1] == 0) {
            if (buf[i + 2] == 1) {
                *sc_len = 3;
                return i;
            }
            if (i + 3 < len && buf[i + 2] == 0 && buf[i + 3] == 1) {
                *sc_len = 4;
                return i;
            }
        }
    }
    *sc_len = 0;
    return len;
}

void *ad_mac_h264_dec_create(void) {
    return calloc(1, sizeof(ADMacH264Decoder));
}

int32_t ad_mac_h264_dec_decode(
    void *dec_ptr,
    const uint8_t *annex_b,
    size_t len,
    uint8_t **out_bgra,
    uint32_t *out_w,
    uint32_t *out_h
) {
    @autoreleasepool {
        ADMacH264Decoder *ctx = (ADMacH264Decoder *)dec_ptr;
        if (!ctx || !annex_b || len == 0 || !out_bgra || !out_w || !out_h) {
            return -1;
        }
        *out_bgra = NULL;
        *out_w = 0;
        *out_h = 0;

        bool params_changed = false;
        uint8_t *avcc = (uint8_t *)malloc(len + 64);
        if (!avcc) {
            return -1;
        }
        size_t avcc_len = 0;

        size_t sc_len = 0;
        size_t pos = ad_find_start_code(annex_b, len, 0, &sc_len);
        while (pos < len) {
            size_t nalu_start = pos + sc_len;
            size_t next_sc_len = 0;
            size_t next_pos = ad_find_start_code(annex_b, len, nalu_start, &next_sc_len);
            size_t nalu_len = next_pos - nalu_start;
            if (nalu_len > 0) {
                const uint8_t *nalu = annex_b + nalu_start;
                uint8_t nal_type = nalu[0] & 0x1F;
                if (nal_type == 7) {
                    if (!ctx->sps || ctx->sps_len != nalu_len || memcmp(ctx->sps, nalu, nalu_len) != 0) {
                        free(ctx->sps);
                        ctx->sps = (uint8_t *)malloc(nalu_len);
                        if (ctx->sps) {
                            memcpy(ctx->sps, nalu, nalu_len);
                            ctx->sps_len = nalu_len;
                            params_changed = true;
                        }
                    }
                } else if (nal_type == 8) {
                    if (!ctx->pps || ctx->pps_len != nalu_len || memcmp(ctx->pps, nalu, nalu_len) != 0) {
                        free(ctx->pps);
                        ctx->pps = (uint8_t *)malloc(nalu_len);
                        if (ctx->pps) {
                            memcpy(ctx->pps, nalu, nalu_len);
                            ctx->pps_len = nalu_len;
                            params_changed = true;
                        }
                    }
                } else if (nal_type != 9) {
                    uint32_t nl = (uint32_t)nalu_len;
                    avcc[avcc_len++] = (uint8_t)(nl >> 24);
                    avcc[avcc_len++] = (uint8_t)(nl >> 16);
                    avcc[avcc_len++] = (uint8_t)(nl >> 8);
                    avcc[avcc_len++] = (uint8_t)(nl);
                    memcpy(avcc + avcc_len, nalu, nalu_len);
                    avcc_len += nalu_len;
                }
            }
            pos = next_pos;
            sc_len = next_sc_len;
        }

        if (params_changed || !ctx->session) {
            if (!ad_dec_rebuild_session(ctx)) {
                free(avcc);
                return 0;
            }
        }
        if (avcc_len == 0 || !ctx->session || !ctx->fmt) {
            free(avcc);
            return 0;
        }

        CMBlockBufferRef bb = NULL;
        OSStatus st = CMBlockBufferCreateWithMemoryBlock(
            NULL,
            avcc,
            avcc_len,
            kCFAllocatorNull,
            NULL,
            0,
            avcc_len,
            0,
            &bb
        );
        if (st != noErr || !bb) {
            free(avcc);
            return -1;
        }

        CMSampleBufferRef sb = NULL;
        const size_t sample_size = avcc_len;
        st = CMSampleBufferCreateReady(
            NULL,
            bb,
            ctx->fmt,
            1,
            0,
            NULL,
            1,
            &sample_size,
            &sb
        );
        CFRelease(bb);
        if (st != noErr || !sb) {
            free(avcc);
            return -1;
        }

        ctx->has_frame = false;
        ctx->decode_status = noErr;
        VTDecodeInfoFlags flags = 0;
        st = VTDecompressionSessionDecodeFrame(ctx->session, sb, 0, NULL, &flags);
        if (st == noErr) {
            VTDecompressionSessionWaitForAsynchronousFrames(ctx->session);
        }
        CFRelease(sb);
        free(avcc);

        if (st != noErr || ctx->decode_status != noErr) {
            return -1;
        }
        if (!ctx->has_frame || !ctx->frame_buf || ctx->frame_w == 0 || ctx->frame_h == 0) {
            return 0;
        }

        size_t needed = (size_t)ctx->frame_w * (size_t)ctx->frame_h * 4;
        uint8_t *copy = (uint8_t *)malloc(needed);
        if (!copy) {
            return -1;
        }
        memcpy(copy, ctx->frame_buf, needed);
        *out_bgra = copy;
        *out_w = ctx->frame_w;
        *out_h = ctx->frame_h;
        return 1;
    }
}

void ad_mac_h264_dec_destroy(void *dec_ptr) {
    ADMacH264Decoder *ctx = (ADMacH264Decoder *)dec_ptr;
    if (!ctx) {
        return;
    }
    ad_dec_reset_session(ctx);
    free(ctx->sps);
    free(ctx->pps);
    free(ctx->frame_buf);
    free(ctx);
}
