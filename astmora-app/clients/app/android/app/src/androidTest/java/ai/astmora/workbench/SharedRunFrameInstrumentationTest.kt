package ai.astmora.workbench

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class SharedRunFrameInstrumentationTest {
    @Test
    fun sharedSocketAnswerIsParsedAndFolded() {
        val started = """
            {"type":"session","message":{"type":"agent_stream","payload":{
              "agentId":"hub","session":"user:hub","seq":1,"part":0,"replay":false,
              "event":{"type":"turn_started","session":"user:hub","userEntryId":"user-1"}
            }}}
        """.trimIndent()
        val answer = """
            {"type":"session","message":{"type":"agent_stream","payload":{
              "agentId":"hub","session":"user:hub","seq":2,"part":0,"replay":false,
              "event":{"type":"answer_delta","round":1,"text":"正在"}
            }}}
        """.trimIndent()
        val repeated = answer.replace("\"replay\":false", "\"replay\":true")

        val run = listOf(started, answer, repeated).fold(null as RemoteChatRun?) { current, text ->
            val parsed = asWorkbenchRunFrame(text)
            assertNotNull("socket frame parses", parsed)
            foldSharedRun(current, parsed!!)
        }
        val checked = run!!

        assertTrue(checked.sending)
        assertEquals("正在", checked.liveAnswer)
        assertTrue(checked.steps.any { it.title == "正在回复" })
    }
}
