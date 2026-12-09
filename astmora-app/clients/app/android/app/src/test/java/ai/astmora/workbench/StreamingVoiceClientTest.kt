package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.ByteBuffer
import java.nio.ByteOrder

class StreamingVoiceClientTest {
    @Test
    fun encodePcm16ToWavProducesValidRiffHeader() {
        val pcm = ByteArray(3200) { (it % 127).toByte() }
        val wav = StreamingVoiceSession.encodePcm16ToWav(pcm, sampleRate = 16_000)
        assertEquals(44 + pcm.size, wav.size)
        assertEquals("RIFF", String(wav, 0, 4, Charsets.US_ASCII))
        assertEquals("WAVE", String(wav, 8, 4, Charsets.US_ASCII))
        assertEquals("fmt ", String(wav, 12, 4, Charsets.US_ASCII))
        assertEquals("data", String(wav, 36, 4, Charsets.US_ASCII))
        val bb = ByteBuffer.wrap(wav).order(ByteOrder.LITTLE_ENDIAN)
        assertEquals(36 + pcm.size, bb.getInt(4))
        assertEquals(16_000, bb.getInt(24))
        assertEquals(pcm.size, bb.getInt(40))
    }

    @Test
    fun computeNormalizedRmsDistinguishesSilenceFromSpeech() {
        val silence = ByteArray(3200)
        val quietRms = StreamingVoiceSession.computeNormalizedRms(silence, silence.size)
        assertTrue(quietRms <= 0.10f)

        val loud = ByteArray(3200)
        val bb = ByteBuffer.wrap(loud).order(ByteOrder.LITTLE_ENDIAN)
        repeat(1600) { idx ->
            bb.putShort(if (idx % 2 == 0) 12000 else -12000)
        }
        val loudRms = StreamingVoiceSession.computeNormalizedRms(loud, loud.size)
        assertTrue("Expected loudRms > 0.7f, got $loudRms", loudRms > 0.7f)
    }

    @Test
    fun buildAudioStreamWsUrlConvertsSchemesAndAttachesToken() {
        assertEquals(
            "ws://192.168.31.110:8000/api/audio/stream?token=dev%2Btok&language=zh",
            StreamingVoiceSession.buildAudioStreamWsUrl(
                baseUrl = "http://192.168.31.110:8000/",
                deviceToken = "dev+tok",
                language = "zh",
                prompt = "",
            ),
        )
        assertEquals(
            "wss://astmora.example.com/api/audio/stream",
            StreamingVoiceSession.buildAudioStreamWsUrl(
                baseUrl = "https://astmora.example.com",
                deviceToken = "",
                language = "",
                prompt = "",
            ),
        )
    }
}
