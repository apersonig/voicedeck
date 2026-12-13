package app.voicedeck.mobile

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.update

enum class MicState { UNKNOWN, OK, OFF }
enum class LinkState { OFFLINE, CONNECTING, CONNECTED }

data class UiState(
    val running: Boolean = false,
    val mic: MicState = MicState.UNKNOWN,
    val micReason: String = "",
    val link: LinkState = LinkState.OFFLINE,
    val linkHost: String = "",
    val stage: String = "Stopped",
    val lastHeard: String = "",
    val lastResult: String = "",
    val modelReady: Boolean = true,
    /** True when the service holds the microphone foreground type (needed to hear you in the background). */
    val micService: Boolean = false,
    val error: String = "",
    val pairStatus: String = "",
    /** Hardware addresses reported by the PC, so the Connection field can show them. */
    val macs: String = "",
    /** AI pass-through is on: after the wake phrase, anything said becomes a task. */
    val passthrough: Boolean = false,
    /** running, paused, done, failed, stopped, or empty when no agent task has run. */
    val agentStatus: String = "",
    val agentMessage: String = "",
)

/** Process-wide state shared by the service (writer) and the screen (reader). */
object Bus {
    val state = MutableStateFlow(UiState())

    fun update(block: (UiState) -> UiState) {
        state.update(block)
    }
}
