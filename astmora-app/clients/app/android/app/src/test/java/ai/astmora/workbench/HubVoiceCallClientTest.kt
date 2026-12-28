package ai.astmora.workbench

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.ByteBuffer
import java.nio.ByteOrder

class HubVoiceCallClientTest {

    @Test
    fun buildVoiceSessionWsUrlHandlesHttpHttpsAndQueryParams() {
        val url1 = HubVoiceCallClient.buildVoiceSessionWsUrl(
            baseUrl = "http://192.168.31.110:8000/",
            deviceToken = "tok-123",
            agentId = "intelligence-hub",
            sessionId = "main",
            voice = "vivian",
            language = "zh",
            ttsFormat = "pcm",
        )
        assertEquals(
            "ws://192.168.31.110:8000/api/voice/session?token=tok-123&agent_id=intelligence-hub&session_id=main&voice=vivian&language=zh&tts_format=pcm",
            url1,
        )

        val url2 = HubVoiceCallClient.buildVoiceSessionWsUrl(
            baseUrl = "https://hub.astmora.ai",
            deviceToken = "",
            agentId = "intelligence-hub",
            sessionId = "main",
            voice = "serena",
            language = "zh",
        )
        assertEquals(
            "wss://hub.astmora.ai/api/voice/session?agent_id=intelligence-hub&session_id=main&voice=serena&language=zh&tts_format=pcm",
            url2,
        )

        val url3 = HubVoiceCallClient.buildVoiceSessionWsUrl(
            baseUrl = "http://192.168.31.104:8000",
            deviceToken = "",
            agentId = "intelligence-hub",
            sessionId = "main",
            voice = "zf_001",
            language = "zh",
            ttsFormat = "pcm",
            continuous = true,
            callId = "vcall-abc123",
            openingLine = "部署完成",
        )
        assertTrue(url3.contains("continuous=true"))
        assertTrue(url3.contains("call_id=vcall-abc123"))
        assertTrue(url3.contains("opening_line="))

        val url4 = HubVoiceCallClient.buildVoiceSessionWsUrl(
            baseUrl = "http://192.168.31.110:8000",
            deviceToken = "",
            agentId = "intelligence-hub",
            sessionId = "main",
            voice = "vivian",
            language = "zh",
            originDeviceId = "android-native-xiaomi12s",
            originDeviceName = "Xiaomi 12S Pro",
            originPlatform = "android",
            targetDeviceId = "workstation",
        )
        assertTrue(url4.contains("origin_device_id=android-native-xiaomi12s"))
        assertTrue(url4.contains("origin_platform=android"))
        assertTrue(url4.contains("target_device_id=workstation"))
    }

    @Test
    fun extractPcm16BytesStripsWavHeaderAndPreservesRawPcm() {
        val pcmPayload = byteArrayOf(10, 0, -10, -1, 32, 0, -32, -1)
        val wav = StreamingVoiceSession.encodePcm16ToWav(pcmPayload, sampleRate = 24_000)
        assertArrayEquals(pcmPayload, HubVoiceCallClient.extractPcm16Bytes(wav, "audio/wav"))
        assertArrayEquals(pcmPayload, HubVoiceCallClient.extractPcm16Bytes(pcmPayload, "audio/pcm"))
    }

    @Test
    fun computeRawRmsReflectsSilenceAndLoudSignal() {
        val silence = ByteArray(1280)
        assertEquals(0f, HubVoiceCallClient.computeRawRms(silence), 0.0001f)

        val loud = ByteBuffer.allocate(1280).order(ByteOrder.LITTLE_ENDIAN).apply {
            repeat(640) { putShort(16384) }
        }.array()
        assertEquals(0.5f, HubVoiceCallClient.computeRawRms(loud), 0.01f)
    }

    @Test
    fun vadEngineDetectsSpeechOnsetSilenceCommitAndBargeIn() {
        val vad = VoiceCallVadEngine(
            frameMs = 40,
            speechStartRms = 0.025f,
            speechContinueRms = 0.015f,
            speechOnsetMs = 120,
            silenceCommitMs = 200,
            bargeInRms = 0.08f,
            bargeInMs = 120,
        )

        // Quiet background stays idle
        assertEquals(VoiceCallVadEngine.Action.None, vad.onFrame(0.005f, assistantSpeaking = false, allowNewUtterance = true))

        // 3 frames (120ms) above speechStartRms triggers StartListening
        assertEquals(VoiceCallVadEngine.Action.None, vad.onFrame(0.04f, assistantSpeaking = false, allowNewUtterance = true))
        assertEquals(VoiceCallVadEngine.Action.None, vad.onFrame(0.04f, assistantSpeaking = false, allowNewUtterance = true))
        assertEquals(VoiceCallVadEngine.Action.StartListening, vad.onFrame(0.04f, assistantSpeaking = false, allowNewUtterance = true))
        assertTrue(vad.speaking)

        // Ongoing speech streams
        assertEquals(VoiceCallVadEngine.Action.StreamFrame, vad.onFrame(0.03f, assistantSpeaking = false, allowNewUtterance = true))

        // 5 frames (200ms) silence triggers CommitUtterance
        repeat(4) {
            assertEquals(VoiceCallVadEngine.Action.StreamFrame, vad.onFrame(0.004f, assistantSpeaking = false, allowNewUtterance = true))
        }
        assertEquals(VoiceCallVadEngine.Action.CommitUtterance, vad.onFrame(0.004f, assistantSpeaking = false, allowNewUtterance = true))

        // While assistant speaks, low noise does NOT barge-in; 3 loud frames (120ms) DO barge-in
        assertEquals(VoiceCallVadEngine.Action.None, vad.onFrame(0.04f, assistantSpeaking = true, allowNewUtterance = false))
        assertEquals(VoiceCallVadEngine.Action.None, vad.onFrame(0.10f, assistantSpeaking = true, allowNewUtterance = false))
        assertEquals(VoiceCallVadEngine.Action.None, vad.onFrame(0.10f, assistantSpeaking = true, allowNewUtterance = false))
        assertEquals(VoiceCallVadEngine.Action.BargeInAndListen, vad.onFrame(0.10f, assistantSpeaking = true, allowNewUtterance = false))
        assertTrue(vad.speaking)
    }
}
