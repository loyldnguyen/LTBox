#include "live_recorder.h"

#include <assert.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>

#include "screenshot.h"
#include "util/log.h"

#define DOWNCAST_VIDEO(SINK) \
    container_of(SINK, struct sc_live_recorder, video_packet_sink)
#define DOWNCAST_AUDIO(SINK) \
    container_of(SINK, struct sc_live_recorder, audio_packet_sink)

static void
clear_gop_buffers(struct sc_live_recorder *lr) {
    for (size_t i = 0; i < lr->gop_video_count; ++i) {
        av_packet_free(&lr->gop_video[i]);
    }
    lr->gop_video_count = 0;

    for (size_t i = 0; i < lr->gop_audio_count; ++i) {
        av_packet_free(&lr->gop_audio[i]);
    }
    lr->gop_audio_count = 0;
    lr->gop_complete = false;
    lr->gop_start_pts = AV_NOPTS_VALUE;
}

static bool
file_exists(const char *path) {
    struct stat st;
    return stat(path, &st) == 0;
}

static void
make_mp4_path(char *path, size_t path_size, char *name, size_t name_size) {
    char out_dir[512];
    sc_screenshot_get_output_dir(out_dir, sizeof(out_dir));
#ifdef _WIN32
    char sep = '\\';
#else
    char sep = '/';
#endif

    time_t now = time(NULL);
    const struct tm *tm_ptr = localtime(&now);
    struct tm tm_now;
    if (tm_ptr) {
        tm_now = *tm_ptr;
    } else {
        memset(&tm_now, 0, sizeof(tm_now));
    }

    char base[64];
    strftime(base, sizeof(base), "scrcpy-%Y%m%d-%H%M%S", &tm_now);

    snprintf(name, name_size, "%s.mp4", base);
    snprintf(path, path_size, "%s%c%s", out_dir, sep, name);
    for (int i = 2; i < 100 && file_exists(path); ++i) {
        snprintf(name, name_size, "%s-%d.mp4", base, i);
        snprintf(path, path_size, "%s%c%s", out_dir, sep, name);
    }
}

static void
on_rec_ended(struct sc_recorder *recorder, bool success, void *userdata) {
    (void) recorder;
    (void) userdata;
    if (success) {
        LOGI("Live recording saved successfully");
    } else {
        LOGW("Live recording ended with error");
    }
}

static bool
video_sink_open(struct sc_packet_sink *sink, const AVCodecParameters *params,
                const struct sc_stream_session *session) {
    struct sc_live_recorder *lr = DOWNCAST_VIDEO(sink);
    sc_mutex_lock(&lr->mutex);
    avcodec_parameters_free(&lr->video_params);
    lr->video_params = avcodec_parameters_alloc();
    if (!lr->video_params || avcodec_parameters_copy(lr->video_params, params) < 0) {
        avcodec_parameters_free(&lr->video_params);
        sc_mutex_unlock(&lr->mutex);
        return false;
    }
    if (session) {
        lr->video_session = *session;
    } else {
        memset(&lr->video_session, 0, sizeof(lr->video_session));
    }
    lr->video_open = true;
    sc_mutex_unlock(&lr->mutex);
    return true;
}

static void
video_sink_close(struct sc_packet_sink *sink) {
    struct sc_live_recorder *lr = DOWNCAST_VIDEO(sink);
    sc_mutex_lock(&lr->mutex);
    lr->video_open = false;
    if (lr->active) {
        lr->rec.video_packet_sink.ops->close(&lr->rec.video_packet_sink);
    }
    sc_mutex_unlock(&lr->mutex);
}

static enum sc_sink_result
video_sink_push(struct sc_packet_sink *sink, const AVPacket *packet) {
    struct sc_live_recorder *lr = DOWNCAST_VIDEO(sink);
    sc_mutex_lock(&lr->mutex);

    if (packet->pts == AV_NOPTS_VALUE) {
        av_packet_free(&lr->video_config_pkt);
        lr->video_config_pkt = av_packet_clone(packet);
        if (lr->active) {
            lr->rec.video_packet_sink.ops->push(&lr->rec.video_packet_sink, packet);
        }
        sc_mutex_unlock(&lr->mutex);
        return SC_SINK_OK;
    }

    if (packet->flags & AV_PKT_FLAG_KEY) {
        clear_gop_buffers(lr);
        lr->gop_complete = true;
        lr->gop_start_pts = packet->pts;
    }

    if (lr->gop_complete) {
        if (lr->gop_video_count < SC_LIVE_REC_MAX_GOP) {
            AVPacket *clone = av_packet_clone(packet);
            if (clone) {
                lr->gop_video[lr->gop_video_count++] = clone;
            }
        } else {
            clear_gop_buffers(lr);
        }
    }

    if (lr->active) {
        if (lr->awaiting_keyframe) {
            if (packet->flags & AV_PKT_FLAG_KEY) {
                lr->awaiting_keyframe = false;
            }
        }
        if (!lr->awaiting_keyframe) {
            lr->rec.video_packet_sink.ops->push(&lr->rec.video_packet_sink, packet);
        }
    }

    sc_mutex_unlock(&lr->mutex);
    return SC_SINK_OK;
}

static bool
audio_sink_open(struct sc_packet_sink *sink, const AVCodecParameters *params,
                const struct sc_stream_session *session) {
    struct sc_live_recorder *lr = DOWNCAST_AUDIO(sink);
    sc_mutex_lock(&lr->mutex);
    avcodec_parameters_free(&lr->audio_params);
    lr->audio_params = avcodec_parameters_alloc();
    if (!lr->audio_params || avcodec_parameters_copy(lr->audio_params, params) < 0) {
        avcodec_parameters_free(&lr->audio_params);
        sc_mutex_unlock(&lr->mutex);
        return false;
    }
    if (session) {
        lr->audio_session = *session;
    } else {
        memset(&lr->audio_session, 0, sizeof(lr->audio_session));
    }
    lr->audio_open = true;
    lr->audio_disabled = false;
    sc_mutex_unlock(&lr->mutex);
    return true;
}

static void
audio_sink_close(struct sc_packet_sink *sink) {
    struct sc_live_recorder *lr = DOWNCAST_AUDIO(sink);
    sc_mutex_lock(&lr->mutex);
    lr->audio_open = false;
    if (lr->active && lr->rec_has_audio) {
        lr->rec.audio_packet_sink.ops->close(&lr->rec.audio_packet_sink);
    }
    sc_mutex_unlock(&lr->mutex);
}

static enum sc_sink_result
audio_sink_push(struct sc_packet_sink *sink, const AVPacket *packet) {
    struct sc_live_recorder *lr = DOWNCAST_AUDIO(sink);
    sc_mutex_lock(&lr->mutex);

    if (packet->pts == AV_NOPTS_VALUE) {
        av_packet_free(&lr->audio_config_pkt);
        lr->audio_config_pkt = av_packet_clone(packet);
        if (lr->active && lr->rec_has_audio) {
            lr->rec.audio_packet_sink.ops->push(&lr->rec.audio_packet_sink, packet);
        }
        sc_mutex_unlock(&lr->mutex);
        return SC_SINK_OK;
    }

    if (lr->gop_complete && lr->gop_start_pts != AV_NOPTS_VALUE
            && packet->pts >= lr->gop_start_pts
            && lr->gop_audio_count < SC_LIVE_REC_MAX_GOP) {
        AVPacket *clone = av_packet_clone(packet);
        if (clone) {
            lr->gop_audio[lr->gop_audio_count++] = clone;
        }
    }

    if (lr->active && lr->rec_has_audio && !lr->awaiting_keyframe) {
        lr->rec.audio_packet_sink.ops->push(&lr->rec.audio_packet_sink, packet);
    }

    sc_mutex_unlock(&lr->mutex);
    return SC_SINK_OK;
}

static void
audio_sink_disable(struct sc_packet_sink *sink) {
    struct sc_live_recorder *lr = DOWNCAST_AUDIO(sink);
    sc_mutex_lock(&lr->mutex);
    lr->audio_disabled = true;
    sc_mutex_unlock(&lr->mutex);
}

bool
sc_live_recorder_init(struct sc_live_recorder *lr) {
    memset(lr, 0, sizeof(*lr));
    lr->gop_start_pts = AV_NOPTS_VALUE;

    if (!sc_mutex_init(&lr->mutex)) {
        return false;
    }

    static const struct sc_packet_sink_ops video_ops = {
        .open = video_sink_open,
        .close = video_sink_close,
        .push = video_sink_push,
    };
    static const struct sc_packet_sink_ops audio_ops = {
        .open = audio_sink_open,
        .close = audio_sink_close,
        .push = audio_sink_push,
        .disable = audio_sink_disable,
    };

    lr->video_packet_sink.ops = &video_ops;
    lr->audio_packet_sink.ops = &audio_ops;
    return true;
}

bool
sc_live_recorder_start(struct sc_live_recorder *lr,
                       char *saved_name, size_t saved_name_size) {
    sc_mutex_lock(&lr->mutex);

    if (lr->active || !lr->video_open || !lr->video_params) {
        sc_mutex_unlock(&lr->mutex);
        return false;
    }

    bool expects_vcfg = lr->video_params->codec_id != AV_CODEC_ID_VP8
                     && lr->video_params->codec_id != AV_CODEC_ID_VP9;
    if (expects_vcfg && !lr->video_config_pkt) {
        sc_mutex_unlock(&lr->mutex);
        return false;
    }

    bool has_audio = false;
    if (lr->audio_open && lr->audio_params && !lr->audio_disabled) {
        bool expects_acfg = lr->audio_params->codec_id != AV_CODEC_ID_PCM_S16LE;
        if (!expects_acfg || lr->audio_config_pkt) {
            has_audio = true;
        }
    }

    char path[640];
    char name[96];
    make_mp4_path(path, sizeof(path), name, sizeof(name));

    static const struct sc_recorder_callbacks cbs = {
        .on_ended = on_rec_ended,
    };
    if (!sc_recorder_init(&lr->rec, path, SC_RECORD_FORMAT_MP4,
                          true, has_audio, SC_ORIENTATION_0, &cbs, lr)) {
        sc_mutex_unlock(&lr->mutex);
        return false;
    }

    if (!sc_recorder_start(&lr->rec)) {
        sc_recorder_destroy(&lr->rec);
        sc_mutex_unlock(&lr->mutex);
        return false;
    }

    if (!lr->rec.video_packet_sink.ops->open(&lr->rec.video_packet_sink,
                                             lr->video_params,
                                             &lr->video_session)) {
        sc_mutex_unlock(&lr->mutex);
        sc_recorder_stop(&lr->rec);
        sc_recorder_join(&lr->rec);
        sc_recorder_destroy(&lr->rec);
        return false;
    }
    if (lr->video_config_pkt) {
        lr->rec.video_packet_sink.ops->push(&lr->rec.video_packet_sink,
                                            lr->video_config_pkt);
    }

    if (has_audio) {
        if (!lr->rec.audio_packet_sink.ops->open(&lr->rec.audio_packet_sink,
                                                 lr->audio_params,
                                                 NULL)) {
            sc_mutex_unlock(&lr->mutex);
            sc_recorder_stop(&lr->rec);
            sc_recorder_join(&lr->rec);
            sc_recorder_destroy(&lr->rec);
            return false;
        }
        if (lr->audio_config_pkt) {
            lr->rec.audio_packet_sink.ops->push(&lr->rec.audio_packet_sink,
                                                lr->audio_config_pkt);
        }
    }

    if (lr->gop_complete && lr->gop_video_count > 0) {
        lr->awaiting_keyframe = false;
        for (size_t i = 0; i < lr->gop_video_count; ++i) {
            lr->rec.video_packet_sink.ops->push(&lr->rec.video_packet_sink,
                                                lr->gop_video[i]);
        }
        if (has_audio) {
            for (size_t i = 0; i < lr->gop_audio_count; ++i) {
                lr->rec.audio_packet_sink.ops->push(&lr->rec.audio_packet_sink,
                                                    lr->gop_audio[i]);
            }
        }
    } else {
        lr->awaiting_keyframe = true;
    }

    lr->active = true;
    lr->rec_initialized = true;
    lr->rec_started = true;
    lr->rec_has_audio = has_audio;
    lr->start_tick = sc_tick_now();
    snprintf(lr->current_name, sizeof(lr->current_name), "%s", name);
    if (saved_name && saved_name_size) {
        snprintf(saved_name, saved_name_size, "%s", name);
    }

    sc_mutex_unlock(&lr->mutex);
    return true;
}

bool
sc_live_recorder_stop(struct sc_live_recorder *lr,
                      char *saved_name, size_t saved_name_size) {
    if (!lr) {
        return false;
    }

    sc_mutex_lock(&lr->mutex);
    if (!lr->active) {
        sc_mutex_unlock(&lr->mutex);
        return false;
    }

    if (saved_name && saved_name_size) {
        snprintf(saved_name, saved_name_size, "%s", lr->current_name);
    }

    lr->active = false;
    lr->rec_initialized = false;
    lr->rec_started = false;
    lr->rec_has_audio = false;
    lr->awaiting_keyframe = false;
    sc_mutex_unlock(&lr->mutex);

    sc_recorder_stop(&lr->rec);
    sc_recorder_join(&lr->rec);
    sc_recorder_destroy(&lr->rec);
    return true;
}

bool
sc_live_recorder_is_recording(struct sc_live_recorder *lr) {
    if (!lr) {
        return false;
    }
    sc_mutex_lock(&lr->mutex);
    bool active = lr->active;
    sc_mutex_unlock(&lr->mutex);
    return active;
}

uint32_t
sc_live_recorder_elapsed_sec(struct sc_live_recorder *lr) {
    if (!lr) {
        return 0;
    }
    sc_mutex_lock(&lr->mutex);
    uint32_t sec = 0;
    if (lr->active) {
        sc_tick delta = sc_tick_now() - lr->start_tick;
        if (delta > 0) {
            sec = (uint32_t) SC_TICK_TO_SEC(delta);
        }
    }
    sc_mutex_unlock(&lr->mutex);
    return sec;
}

void
sc_live_recorder_destroy(struct sc_live_recorder *lr) {
    if (!lr) {
        return;
    }

    sc_live_recorder_stop(lr, NULL, 0);

    sc_mutex_lock(&lr->mutex);
    clear_gop_buffers(lr);
    av_packet_free(&lr->video_config_pkt);
    av_packet_free(&lr->audio_config_pkt);
    avcodec_parameters_free(&lr->video_params);
    avcodec_parameters_free(&lr->audio_params);
    sc_mutex_unlock(&lr->mutex);

    sc_mutex_destroy(&lr->mutex);
}
