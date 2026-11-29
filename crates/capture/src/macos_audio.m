#import <AudioToolbox/AudioToolbox.h>
#import <CoreAudio/CoreAudio.h>
#import <CoreGraphics/CoreGraphics.h>
#import <CoreMedia/CoreMedia.h>
#import <Foundation/Foundation.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>

#include <errno.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/time.h>

// ---------------------------------------------------------------------------
// Thread-safe PCM i16 ring buffer
// ---------------------------------------------------------------------------

typedef struct {
    int16_t *data;
    size_t cap;
    size_t head;
    size_t len;
    pthread_mutex_t lock;
    pthread_cond_t cond;
    bool stopped;
} ADAudioRing;

static void ad_ring_init(ADAudioRing *r, size_t cap_samples) {
    memset(r, 0, sizeof(*r));
    r->data = (int16_t *)calloc(cap_samples, sizeof(int16_t));
    r->cap = r->data ? cap_samples : 0;
    pthread_mutex_init(&r->lock, NULL);
    pthread_cond_init(&r->cond, NULL);
}

static void ad_ring_destroy(ADAudioRing *r) {
    pthread_mutex_lock(&r->lock);
    r->stopped = true;
    pthread_cond_broadcast(&r->cond);
    pthread_mutex_unlock(&r->lock);
    free(r->data);
    r->data = NULL;
    r->cap = 0;
    pthread_cond_destroy(&r->cond);
    pthread_mutex_destroy(&r->lock);
}

static void ad_ring_push(ADAudioRing *r, const int16_t *samples, size_t count) {
    if (!samples || count == 0 || r->cap == 0) {
        return;
    }
    pthread_mutex_lock(&r->lock);
    if (!r->stopped) {
        if (count >= r->cap) {
            samples += (count - r->cap);
            count = r->cap;
            r->head = 0;
            r->len = 0;
        } else if (r->len + count > r->cap) {
            size_t drop = (r->len + count) - r->cap;
            r->head = (r->head + drop) % r->cap;
            r->len -= drop;
        }
        size_t tail = (r->head + r->len) % r->cap;
        size_t first = r->cap - tail;
        if (first > count) first = count;
        memcpy(r->data + tail, samples, first * sizeof(int16_t));
        if (count > first) {
            memcpy(r->data, samples + first, (count - first) * sizeof(int16_t));
        }
        r->len += count;
        pthread_cond_signal(&r->cond);
    }
    pthread_mutex_unlock(&r->lock);
}

static size_t ad_ring_pop(ADAudioRing *r, int16_t *dst, size_t max_samples, uint32_t timeout_ms) {
    if (!dst || max_samples == 0 || r->cap == 0) {
        return 0;
    }
    pthread_mutex_lock(&r->lock);
    if (r->len == 0 && !r->stopped && timeout_ms > 0) {
        struct timeval tv;
        gettimeofday(&tv, NULL);
        uint64_t nsec = (uint64_t)tv.tv_usec * 1000ULL + (uint64_t)timeout_ms * 1000000ULL;
        struct timespec ts;
        ts.tv_sec = tv.tv_sec + (time_t)(nsec / 1000000000ULL);
        ts.tv_nsec = (long)(nsec % 1000000000ULL);
        while (r->len == 0 && !r->stopped) {
            if (pthread_cond_timedwait(&r->cond, &r->lock, &ts) == ETIMEDOUT) {
                break;
            }
        }
    }
    size_t take = r->len < max_samples ? r->len : max_samples;
    if (take > 0) {
        size_t first = r->cap - r->head;
        if (first > take) first = take;
        memcpy(dst, r->data + r->head, first * sizeof(int16_t));
        if (take > first) {
            memcpy(dst + first, r->data, (take - first) * sizeof(int16_t));
        }
        r->head = (r->head + take) % r->cap;
        r->len -= take;
    }
    pthread_mutex_unlock(&r->lock);
    return take;
}

static void ad_fill_pcm_asbd(AudioStreamBasicDescription *asbd, uint32_t sample_rate, uint16_t channels) {
    memset(asbd, 0, sizeof(*asbd));
    asbd->mSampleRate = (Float64)sample_rate;
    asbd->mFormatID = kAudioFormatLinearPCM;
    asbd->mFormatFlags = kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked;
    asbd->mFramesPerPacket = 1;
    asbd->mChannelsPerFrame = channels;
    asbd->mBitsPerChannel = 16;
    asbd->mBytesPerFrame = channels * 2;
    asbd->mBytesPerPacket = channels * 2;
}

// ---------------------------------------------------------------------------
// AudioQueue output player
// ---------------------------------------------------------------------------

#define AD_PLAYER_BUFS 8

typedef struct {
    AudioQueueRef queue;
    AudioQueueBufferRef bufs[AD_PLAYER_BUFS];
    bool free_mask[AD_PLAYER_BUFS];
    pthread_mutex_t lock;
    bool stopped;
} ADMacAudioPlayer;

static void ad_player_cb(void *inUserData, AudioQueueRef inAQ, AudioQueueBufferRef inBuffer) {
    (void)inAQ;
    ADMacAudioPlayer *p = (ADMacAudioPlayer *)inUserData;
    if (!p) {
        return;
    }
    pthread_mutex_lock(&p->lock);
    if (!p->stopped) {
        for (int i = 0; i < AD_PLAYER_BUFS; i++) {
            if (p->bufs[i] == inBuffer) {
                p->free_mask[i] = true;
                break;
            }
        }
    }
    pthread_mutex_unlock(&p->lock);
}

void *ad_mac_audio_player_create(uint32_t sample_rate, uint16_t channels) {
    if (sample_rate == 0 || channels == 0) {
        return NULL;
    }
    ADMacAudioPlayer *p = (ADMacAudioPlayer *)calloc(1, sizeof(ADMacAudioPlayer));
    if (!p) {
        return NULL;
    }
    pthread_mutex_init(&p->lock, NULL);

    AudioStreamBasicDescription asbd;
    ad_fill_pcm_asbd(&asbd, sample_rate, channels);

    OSStatus st = AudioQueueNewOutput(&asbd, ad_player_cb, p, NULL, NULL, 0, &p->queue);
    if (st != noErr || !p->queue) {
        pthread_mutex_destroy(&p->lock);
        free(p);
        return NULL;
    }

    UInt32 buf_bytes = (UInt32)((sample_rate / 20) * channels * 2); // ~50 ms
    if (buf_bytes < 2048) buf_bytes = 2048;
    for (int i = 0; i < AD_PLAYER_BUFS; i++) {
        if (AudioQueueAllocateBuffer(p->queue, buf_bytes, &p->bufs[i]) == noErr && p->bufs[i]) {
            p->free_mask[i] = true;
        }
    }
    AudioQueueStart(p->queue, NULL);
    return (void *)p;
}

bool ad_mac_audio_player_push(void *player_ptr, const int16_t *samples, size_t sample_count) {
    ADMacAudioPlayer *p = (ADMacAudioPlayer *)player_ptr;
    if (!p || !p->queue || !samples || sample_count == 0) {
        return false;
    }

    size_t byte_offset = 0;
    size_t total_bytes = sample_count * sizeof(int16_t);
    const uint8_t *src = (const uint8_t *)samples;

    while (byte_offset < total_bytes) {
        AudioQueueBufferRef chosen = NULL;
        pthread_mutex_lock(&p->lock);
        if (!p->stopped) {
            for (int i = 0; i < AD_PLAYER_BUFS; i++) {
                if (p->free_mask[i] && p->bufs[i]) {
                    p->free_mask[i] = false;
                    chosen = p->bufs[i];
                    break;
                }
            }
        }
        pthread_mutex_unlock(&p->lock);

        if (!chosen) {
            // Queue is full: drop tail instead of blocking or accumulating lag.
            return false;
        }

        size_t chunk = total_bytes - byte_offset;
        if (chunk > chosen->mAudioDataBytesCapacity) {
            chunk = chosen->mAudioDataBytesCapacity;
        }
        memcpy(chosen->mAudioData, src + byte_offset, chunk);
        chosen->mAudioDataByteSize = (UInt32)chunk;
        OSStatus st = AudioQueueEnqueueBuffer(p->queue, chosen, 0, NULL);
        if (st != noErr) {
            pthread_mutex_lock(&p->lock);
            for (int i = 0; i < AD_PLAYER_BUFS; i++) {
                if (p->bufs[i] == chosen) {
                    p->free_mask[i] = true;
                    break;
                }
            }
            pthread_mutex_unlock(&p->lock);
            return false;
        }
        byte_offset += chunk;
    }
    return true;
}

void ad_mac_audio_player_destroy(void *player_ptr) {
    ADMacAudioPlayer *p = (ADMacAudioPlayer *)player_ptr;
    if (!p) {
        return;
    }
    pthread_mutex_lock(&p->lock);
    p->stopped = true;
    pthread_mutex_unlock(&p->lock);
    if (p->queue) {
        AudioQueueStop(p->queue, true);
        AudioQueueDispose(p->queue, true);
        p->queue = NULL;
    }
    pthread_mutex_destroy(&p->lock);
    free(p);
}

// ---------------------------------------------------------------------------
// AudioQueue microphone input capture
// ---------------------------------------------------------------------------

#define AD_MIC_BUFS 6

typedef struct {
    AudioQueueRef queue;
    AudioQueueBufferRef bufs[AD_MIC_BUFS];
    ADAudioRing ring;
    bool stopped;
} ADMacMicCapture;

static void ad_mic_cb(
    void *inUserData,
    AudioQueueRef inAQ,
    AudioQueueBufferRef inBuffer,
    const AudioTimeStamp *inStartTime,
    UInt32 inNumberPacketDescriptions,
    const AudioStreamPacketDescription *inPacketDescs
) {
    (void)inStartTime;
    (void)inNumberPacketDescriptions;
    (void)inPacketDescs;
    ADMacMicCapture *m = (ADMacMicCapture *)inUserData;
    if (!m || m->stopped) {
        return;
    }
    if (inBuffer->mAudioDataByteSize >= 2 && inBuffer->mAudioData) {
        size_t count = inBuffer->mAudioDataByteSize / sizeof(int16_t);
        ad_ring_push(&m->ring, (const int16_t *)inBuffer->mAudioData, count);
    }
    if (!m->stopped) {
        AudioQueueEnqueueBuffer(inAQ, inBuffer, 0, NULL);
    }
}

void *ad_mac_mic_create(uint32_t sample_rate, uint16_t channels) {
    if (sample_rate == 0 || channels == 0) {
        return NULL;
    }
    ADMacMicCapture *m = (ADMacMicCapture *)calloc(1, sizeof(ADMacMicCapture));
    if (!m) {
        return NULL;
    }
    ad_ring_init(&m->ring, (size_t)sample_rate * channels * 2);

    AudioStreamBasicDescription asbd;
    ad_fill_pcm_asbd(&asbd, sample_rate, channels);

    OSStatus st = AudioQueueNewInput(&asbd, ad_mic_cb, m, NULL, NULL, 0, &m->queue);
    if (st != noErr || !m->queue) {
        ad_ring_destroy(&m->ring);
        free(m);
        return NULL;
    }

    UInt32 buf_bytes = (UInt32)((sample_rate / 50) * channels * 2); // 20 ms
    if (buf_bytes < 640) buf_bytes = 640;
    for (int i = 0; i < AD_MIC_BUFS; i++) {
        if (AudioQueueAllocateBuffer(m->queue, buf_bytes, &m->bufs[i]) == noErr && m->bufs[i]) {
            AudioQueueEnqueueBuffer(m->queue, m->bufs[i], 0, NULL);
        }
    }
    if (AudioQueueStart(m->queue, NULL) != noErr) {
        m->stopped = true;
        AudioQueueStop(m->queue, true);
        AudioQueueDispose(m->queue, true);
        ad_ring_destroy(&m->ring);
        free(m);
        return NULL;
    }
    return (void *)m;
}

size_t ad_mac_mic_read(void *mic_ptr, int16_t *dst, size_t max_samples, uint32_t timeout_ms) {
    ADMacMicCapture *m = (ADMacMicCapture *)mic_ptr;
    if (!m) {
        return 0;
    }
    return ad_ring_pop(&m->ring, dst, max_samples, timeout_ms);
}

void ad_mac_mic_destroy(void *mic_ptr) {
    ADMacMicCapture *m = (ADMacMicCapture *)mic_ptr;
    if (!m) {
        return;
    }
    m->stopped = true;
    if (m->queue) {
        AudioQueueStop(m->queue, true);
        AudioQueueDispose(m->queue, true);
        m->queue = NULL;
    }
    ad_ring_destroy(&m->ring);
    free(m);
}

// ---------------------------------------------------------------------------
// ScreenCaptureKit system audio capture (no virtual audio driver needed)
// ---------------------------------------------------------------------------

@class ADSCAudioDelegate;

typedef struct {
    SCStream *stream;
    ADSCAudioDelegate *delegate;
    dispatch_queue_t queue;
    ADAudioRing ring;
    uint16_t channels;
    bool stopped;
} ADMacSysAudio;

@interface ADSCAudioDelegate : NSObject <SCStreamOutput, SCStreamDelegate>
@property (nonatomic, assign) ADMacSysAudio *ctx;
@end

@implementation ADSCAudioDelegate

- (void)stream:(SCStream *)stream
    didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer
                   ofType:(SCStreamOutputType)type {
    (void)stream;
    if (type != SCStreamOutputTypeAudio || !sampleBuffer || !CMSampleBufferIsValid(sampleBuffer)) {
        return;
    }
    ADMacSysAudio *ctx = self.ctx;
    if (!ctx || ctx->stopped) {
        return;
    }

    CMFormatDescriptionRef fmt = CMSampleBufferGetFormatDescription(sampleBuffer);
    const AudioStreamBasicDescription *asbd = fmt ? CMAudioFormatDescriptionGetStreamBasicDescription(fmt) : NULL;
    if (!asbd) {
        return;
    }

    CMItemCount frames = CMSampleBufferGetNumSamples(sampleBuffer);
    if (frames <= 0) {
        return;
    }

    CMBlockBufferRef block = NULL;
    size_t abl_size = 0;
    CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sampleBuffer, &abl_size, NULL, 0, NULL, NULL, 0, NULL
    );
    if (abl_size == 0) {
        return;
    }
    AudioBufferList *abl = (AudioBufferList *)malloc(abl_size);
    if (!abl) {
        return;
    }

    OSStatus st = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sampleBuffer,
        NULL,
        abl,
        abl_size,
        NULL,
        NULL,
        kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
        &block
    );
    if (st != noErr) {
        free(abl);
        if (block) CFRelease(block);
        return;
    }

    bool is_float = (asbd->mFormatFlags & kAudioFormatFlagIsFloat) != 0;
    bool is_non_interleaved = (asbd->mFormatFlags & kAudioFormatFlagIsNonInterleaved) != 0;
    uint32_t bits = asbd->mBitsPerChannel;
    uint32_t ch = asbd->mChannelsPerFrame > 0 ? asbd->mChannelsPerFrame : 2;
    size_t nf = (size_t)frames;

    int16_t *pcm = (int16_t *)malloc(nf * 2 * sizeof(int16_t));
    if (pcm) {
        bool converted = false;
        if (is_float && bits == 32 && is_non_interleaved && abl->mNumberBuffers >= 1) {
            const float *l_buf = (const float *)abl->mBuffers[0].mData;
            const float *r_buf = abl->mNumberBuffers >= 2 ? (const float *)abl->mBuffers[1].mData : l_buf;
            size_t avail = abl->mBuffers[0].mDataByteSize / sizeof(float);
            if (avail < nf) nf = avail;
            if (l_buf && r_buf) {
                for (size_t i = 0; i < nf; i++) {
                    float fl = l_buf[i];
                    float fr = r_buf[i];
                    if (fl > 1.0f) fl = 1.0f; else if (fl < -1.0f) fl = -1.0f;
                    if (fr > 1.0f) fr = 1.0f; else if (fr < -1.0f) fr = -1.0f;
                    pcm[i * 2] = (int16_t)(fl * 32767.0f);
                    pcm[i * 2 + 1] = (int16_t)(fr * 32767.0f);
                }
                converted = true;
            }
        } else if (is_float && bits == 32 && !is_non_interleaved && abl->mNumberBuffers >= 1) {
            const float *in_f = (const float *)abl->mBuffers[0].mData;
            size_t avail = abl->mBuffers[0].mDataByteSize / (sizeof(float) * ch);
            if (avail < nf) nf = avail;
            if (in_f) {
                for (size_t i = 0; i < nf; i++) {
                    float fl = in_f[i * ch];
                    float fr = ch > 1 ? in_f[i * ch + 1] : fl;
                    if (fl > 1.0f) fl = 1.0f; else if (fl < -1.0f) fl = -1.0f;
                    if (fr > 1.0f) fr = 1.0f; else if (fr < -1.0f) fr = -1.0f;
                    pcm[i * 2] = (int16_t)(fl * 32767.0f);
                    pcm[i * 2 + 1] = (int16_t)(fr * 32767.0f);
                }
                converted = true;
            }
        } else if (!is_float && bits == 16 && !is_non_interleaved && abl->mNumberBuffers >= 1) {
            const int16_t *in_i = (const int16_t *)abl->mBuffers[0].mData;
            size_t avail = abl->mBuffers[0].mDataByteSize / (sizeof(int16_t) * ch);
            if (avail < nf) nf = avail;
            if (in_i) {
                for (size_t i = 0; i < nf; i++) {
                    int16_t l = in_i[i * ch];
                    int16_t r = ch > 1 ? in_i[i * ch + 1] : l;
                    pcm[i * 2] = l;
                    pcm[i * 2 + 1] = r;
                }
                converted = true;
            }
        }
        if (converted && nf > 0) {
            ad_ring_push(&ctx->ring, pcm, nf * 2);
        }
        free(pcm);
    }

    free(abl);
    if (block) CFRelease(block);
}

- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    (void)stream;
    (void)error;
    ADMacSysAudio *ctx = self.ctx;
    if (!ctx) return;
    pthread_mutex_lock(&ctx->ring.lock);
    ctx->stopped = true;
    ctx->ring.stopped = true;
    pthread_cond_broadcast(&ctx->ring.cond);
    pthread_mutex_unlock(&ctx->ring.lock);
}

@end

void *ad_mac_sys_audio_create(uint32_t sample_rate, uint16_t channels) {
    @autoreleasepool {
        if (!CGPreflightScreenCaptureAccess() || sample_rate == 0 || channels == 0) {
            return NULL;
        }
        __block SCShareableContent *content = nil;
        dispatch_semaphore_t sem = dispatch_semaphore_create(0);
        [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                                                  onScreenWindowsOnly:YES
                                                    completionHandler:^(SCShareableContent *c, NSError *e) {
            if (!e && c) content = c;
            dispatch_semaphore_signal(sem);
        }];
        if (dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(3 * NSEC_PER_SEC))) != 0) {
            return NULL;
        }
        SCDisplay *disp = content.displays.firstObject;
        if (!disp) {
            return NULL;
        }

        SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:disp excludingWindows:@[]];
        SCStreamConfiguration *cfg = [[SCStreamConfiguration alloc] init];
        cfg.width = 2;
        cfg.height = 2;
        cfg.minimumFrameInterval = CMTimeMake(1, 1);
        cfg.capturesAudio = YES;
        cfg.excludesCurrentProcessAudio = YES;
        cfg.sampleRate = (NSInteger)sample_rate;
        cfg.channelCount = (NSInteger)channels;

        ADMacSysAudio *ctx = (ADMacSysAudio *)calloc(1, sizeof(ADMacSysAudio));
        if (!ctx) {
            return NULL;
        }
        ctx->channels = channels;
        ad_ring_init(&ctx->ring, (size_t)sample_rate * channels * 2);
        ctx->queue = dispatch_queue_create("com.exalink.agentdesk.sysaudio", DISPATCH_QUEUE_SERIAL);

        ADSCAudioDelegate *del = [[ADSCAudioDelegate alloc] init];
        del.ctx = ctx;
        ctx->delegate = del;

        SCStream *stream = [[SCStream alloc] initWithFilter:filter configuration:cfg delegate:del];
        if (!stream) {
            del.ctx = NULL;
            ad_ring_destroy(&ctx->ring);
            free(ctx);
            return NULL;
        }

        NSError *add_err = nil;
        if (![stream addStreamOutput:del type:SCStreamOutputTypeAudio sampleHandlerQueue:ctx->queue error:&add_err] ||
            add_err) {
            del.ctx = NULL;
            ad_ring_destroy(&ctx->ring);
            free(ctx);
            return NULL;
        }

        __block BOOL ok = NO;
        dispatch_semaphore_t sem2 = dispatch_semaphore_create(0);
        [stream startCaptureWithCompletionHandler:^(NSError *err) {
            ok = (err == nil);
            dispatch_semaphore_signal(sem2);
        }];
        if (dispatch_semaphore_wait(sem2, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(3 * NSEC_PER_SEC))) != 0 || !ok) {
            del.ctx = NULL;
            ad_ring_destroy(&ctx->ring);
            free(ctx);
            return NULL;
        }

        ctx->stream = stream;
        return (void *)ctx;
    }
}

size_t ad_mac_sys_audio_read(void *cap_ptr, int16_t *dst, size_t max_samples, uint32_t timeout_ms) {
    ADMacSysAudio *ctx = (ADMacSysAudio *)cap_ptr;
    if (!ctx) {
        return 0;
    }
    return ad_ring_pop(&ctx->ring, dst, max_samples, timeout_ms);
}

void ad_mac_sys_audio_destroy(void *cap_ptr) {
    @autoreleasepool {
        ADMacSysAudio *ctx = (ADMacSysAudio *)cap_ptr;
        if (!ctx) {
            return;
        }
        ctx->stopped = true;
        if (ctx->stream) {
            dispatch_semaphore_t sem = dispatch_semaphore_create(0);
            [ctx->stream stopCaptureWithCompletionHandler:^(NSError *err) {
                (void)err;
                dispatch_semaphore_signal(sem);
            }];
            dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(1500 * NSEC_PER_MSEC)));
        }
        if (ctx->delegate) {
            ctx->delegate.ctx = NULL;
        }
        if (ctx->queue) {
            dispatch_sync(ctx->queue, ^{});
        }
        ctx->stream = nil;
        ctx->delegate = nil;
        ctx->queue = nil;
        ad_ring_destroy(&ctx->ring);
        free(ctx);
    }
}
