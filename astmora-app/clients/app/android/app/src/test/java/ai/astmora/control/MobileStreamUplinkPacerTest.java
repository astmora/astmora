package ai.astmora.control;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class MobileStreamUplinkPacerTest {

    @Test
    public void firstAckCalibratesRttAndNormal60fpsStreamNeverDropsPFrames() {
        MobileStreamUplink.FramePacer pacer = new MobileStreamUplink.FramePacer();
        long t = 10_000L;
        // Send initial frames before first ACK arrives (25ms RTT, 60fps = ~16.6ms/frame).
        pacer.onFrameSentAt(16_666L, t);
        pacer.onFrameSentAt(33_333L, t + 16);
        assertTrue(pacer.allowDeltaAt(60, t + 20));

        // First ACK arrives 25ms after frame 1 was sent -> smoothedRttMs must calibrate immediately.
        pacer.onAckAt(16_666L, t + 25);
        assertEquals(25.0, pacer.smoothedRttMs(), 0.5);

        // Simulate 2 seconds of 60fps video over 40ms Relay RTT with 28ms viewer ACK throttling
        // and occasional 60ms Wi-Fi jitter spikes: allowDelta must stay TRUE on every single frame!
        long ptsUs = 50_000L;
        long now = t + 33;
        long lastAckSent = now;
        for (int i = 0; i < 120; i++) {
            assertTrue("frame " + i + " should not be dropped on normal RTT", pacer.allowDeltaAt(60, now));
            pacer.onFrameSentAt(ptsUs, now);
            if (now - lastAckSent >= 32) {
                long rttJitter = (i % 15 == 0) ? 85L : 40L;
                long ackPts = ptsUs - (rttJitter * 1000L);
                if (ackPts > 0) {
                    pacer.onAckAt(ackPts, now);
                    lastAckSent = now;
                }
            }
            ptsUs += 16_666L;
            now += 16L;
        }
    }

    @Test
    public void genuineBufferbloatTripsEmergencyCircuitBreakerAndRecoversAfterAck() {
        MobileStreamUplink.FramePacer pacer = new MobileStreamUplink.FramePacer();
        long t = 20_000L;
        pacer.onFrameSentAt(16_666L, t);
        pacer.onAckAt(16_666L, t + 20);

        // Simulate total network stall: 25 frames sent over 750ms with zero ACKs.
        long ptsUs = 33_333L;
        long now = t + 40;
        boolean tripped = false;
        for (int i = 0; i < 30; i++) {
            if (!pacer.allowDeltaAt(60, now)) {
                tripped = true;
                break;
            }
            pacer.onFrameSentAt(ptsUs, now);
            ptsUs += 16_666L;
            now += 30L;
        }
        assertTrue("severe stall must trip emergency circuit breaker", tripped);

        // Once receiver catches up and ACKs, allowDelta immediately resumes.
        pacer.onAckAt(ptsUs, now + 10);
        assertEquals(0, pacer.inFlightCount());
        assertTrue(pacer.allowDeltaAt(60, now + 16));
    }

    @Test
    public void emergencyLimitStaysGenerousEvenBeforeCalibration() {
        assertTrue(MobileStreamUplink.FramePacer.emergencyLimitForRtt(0.0, 60) >= 24);
        assertTrue(MobileStreamUplink.FramePacer.emergencyLimitForRtt(25.0, 60) >= 24);
        assertTrue(MobileStreamUplink.FramePacer.emergencyLimitForRtt(100.0, 60) >= 30);
        assertFalse(MobileStreamUplink.FramePacer.emergencyLimitForRtt(500.0, 60) > 48);
    }
}
