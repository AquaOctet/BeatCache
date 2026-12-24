#include <cstddef>
#include <new>

#include "signalsmith-stretch.h"

namespace {

// Interleaved samples, read and written channel by channel.
template <typename Sample> struct Interleaved {
    Sample *data;
    int channels;

    struct Channel {
        Sample *data;
        int step;
        Sample &operator[](int frame) const { return data[std::ptrdiff_t(frame) * step]; }
    };
    Channel operator[](int channel) const { return {data + channel, channels}; }
};

struct Stretch {
    // The same seed every time, so that a sample always sounds the same.
    signalsmith::stretch::SignalsmithStretch<float> inner{0L};
    int channels;
};

} // namespace

// Nothing may be thrown into Rust: a failure is null or false.
extern "C" {

void *beatcache_stretch_new(int channels, float rate) noexcept {
    Stretch *stretch = nullptr;
    try {
        stretch = new Stretch;
        stretch->channels = channels;
        stretch->inner.presetDefault(channels, rate);
        return stretch;
    } catch (...) {
        delete stretch;
        return nullptr;
    }
}

void beatcache_stretch_free(void *stretch) noexcept { delete static_cast<Stretch *>(stretch); }

int beatcache_stretch_input_latency(const void *stretch) noexcept {
    return static_cast<const Stretch *>(stretch)->inner.inputLatency();
}

int beatcache_stretch_output_latency(const void *stretch) noexcept {
    return static_cast<const Stretch *>(stretch)->inner.outputLatency();
}

bool beatcache_stretch_process(void *stretch, const float *input, int frames_in, float *output,
                               int frames_out) noexcept {
    auto &s = *static_cast<Stretch *>(stretch);
    try {
        s.inner.process(Interleaved<const float>{input, s.channels}, frames_in,
                        Interleaved<float>{output, s.channels}, frames_out);
        return true;
    } catch (...) {
        return false;
    }
}
}
