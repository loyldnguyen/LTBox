#ifndef SC_LIVE_RECORDER_H
#define SC_LIVE_RECORDER_H

#include "common.h"

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <libavcodec/packet.h>
#include <libavcodec/avcodec.h>

#include "recorder.h"
#include "trait/packet_sink.h"
#include "util/thread.h"
#include "util/tick.h"

#define SC_LIVE_REC_MAX_GOP 256

struct sc_live_recorder {
    struct sc_packet_sink video_packet_sink;
    struct sc_packet_sink audio_packet_sink;

    sc_mutex mutex;

    bool video_open;
    AVCodecParameters *video_params;
    struct sc_stream_session video_session;
    AVPacket *video_config_pkt;

    bool audio_open;
    bool audio_disabled;
    AVCodecParameters *audio_params;
    struct sc_stream_session audio_session;
    AVPacket *audio_config_pkt;

    // Buffered latest GOP so on-demand MP4 starts smoothly on a keyframe
    AVPacket *gop_video[SC_LIVE_REC_MAX_GOP];
    size_t gop_video_count;
    AVPacket *gop_audio[SC_LIVE_REC_MAX_GOP];
    size_t gop_audio_count;
    bool gop_complete;
    int64_t gop_start_pts;

    // Active MP4 recording state
    bool active;
    bool rec_initialized;
    bool rec_started;
    bool rec_has_audio;
    bool awaiting_keyframe;
    sc_tick start_tick;
    char current_name[96];
    struct sc_recorder rec;
};

bool
sc_live_recorder_init(struct sc_live_recorder *lr);

void
sc_live_recorder_destroy(struct sc_live_recorder *lr);

bool
sc_live_recorder_start(struct sc_live_recorder *lr,
                       char *saved_name, size_t saved_name_size);

bool
sc_live_recorder_stop(struct sc_live_recorder *lr,
                      char *saved_name, size_t saved_name_size);

bool
sc_live_recorder_is_recording(struct sc_live_recorder *lr);

uint32_t
sc_live_recorder_elapsed_sec(struct sc_live_recorder *lr);

#endif
