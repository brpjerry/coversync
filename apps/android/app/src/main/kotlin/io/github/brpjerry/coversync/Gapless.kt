@file:OptIn(UnstableApi::class)

package io.github.brpjerry.coversync

import android.content.Context
import android.media.MediaFormat
import android.os.Handler
import androidx.annotation.OptIn
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.ParsableByteArray
import androidx.media3.common.util.UnstableApi
import androidx.media3.container.OpusUtil
import androidx.media3.exoplayer.DecoderReuseEvaluation
import androidx.media3.exoplayer.FormatHolder
import androidx.media3.exoplayer.audio.AudioRendererEventListener
import androidx.media3.exoplayer.audio.DefaultAudioSink
import androidx.media3.exoplayer.audio.MediaCodecAudioRenderer
import androidx.media3.exoplayer.mediacodec.MediaCodecSelector
import androidx.media3.extractor.ExtractorOutput
import androidx.media3.extractor.ForwardingExtractor
import androidx.media3.extractor.ForwardingExtractorOutput
import androidx.media3.extractor.ForwardingTrackOutput
import androidx.media3.extractor.TrackOutput
import androidx.media3.extractor.ogg.OggExtractor

/**
 * Reads Ogg files, and tells the player where an Opus track ends. Opus comes in
 * packets of a fixed length, and the file says how much of the last one is
 * sound. Media3's own extractor leaves that out, and the rest of the packet
 * then is a gap of up to 20 ms before the next track.
 */
class OpusExtractor : ForwardingExtractor(OggExtractor()) {
    override fun init(output: ExtractorOutput) = super.init(
        object : ForwardingExtractorOutput(output) {
            override fun track(id: Int, type: Int): TrackOutput = Trimmed(super.track(id, type))
        },
    )

    private class Trimmed(output: TrackOutput) : ForwardingTrackOutput(output) {
        /** Held back until the first packet, which it takes to complete it. */
        private var format: Format? = null
        private var duration = 0L

        override fun format(format: Format) {
            if (format.sampleMimeType == MimeTypes.AUDIO_OPUS) this.format = format else super.format(format)
        }

        override fun durationUs(durationUs: Long) {
            duration = durationUs
            super.durationUs(durationUs)
        }

        override fun sampleData(data: ParsableByteArray, length: Int) {
            format?.let {
                val padding = opusPadding(duration, OpusUtil.getPacketDurationUs(data.data))
                super.format(it.buildUpon().setEncoderPadding(padding).build())
            }
            format = null
            super.sampleData(data, length)
        }
    }
}

/**
 * Media3's own, but it cuts each track's ends off only once. When a track gets
 * a new decoder, the first of an Opus track's sound comes marked as the end of
 * the track before. Media3 then ends that a second time, and cuts into the new
 * one.
 */
class GaplessRenderer(context: Context, handler: Handler, listener: AudioRendererEventListener) : MediaCodecAudioRenderer(
    context, MediaCodecSelector.DEFAULT, handler, listener, DefaultAudioSink.Builder(context).build(),
) {
    /** What went into the decoder last. */
    private var input: Format? = null

    /** What the sink was last told, of the track and of the decoder. */
    private var told: Format? = null
    private var decoder: MediaFormat? = null

    override fun onInputFormatChanged(formatHolder: FormatHolder): DecoderReuseEvaluation? {
        input = formatHolder.format
        return super.onInputFormatChanged(formatHolder)
    }

    override fun onOutputFormatChanged(format: Format, mediaFormat: MediaFormat?) {
        // A new decoder has only had the new track.
        val track = if (mediaFormat !== decoder) input ?: format else format
        if (track === told && mediaFormat === decoder) return
        told = track
        decoder = mediaFormat
        super.onOutputFormatChanged(track, mediaFormat)
    }
}

/** How many samples too many the packets of a track that's [duration] µs long have, if each is [packet] µs. */
fun opusPadding(duration: Long, packet: Long): Int {
    // Both were rounded down from samples, 48 to a millisecond.
    fun samples(us: Long) = (us * 48 + 999) / 1000
    return Math.floorMod(-samples(duration), samples(packet)).toInt()
}
