package app.voicedeck.mobile

/**
 * Decides whether the microphone is effectively off. Pure logic (no Android classes)
 * so it can be unit tested on a laptop.
 *
 * No single Android API reports "the privacy toggle is off" on every build, so this
 * combines several signals. Any one of them is enough.
 */
class MicJudge(private val silenceMs: Long = 6000) {
    data class Inputs(
        /** RECORD_AUDIO permission granted to the app. */
        val permission: Boolean,
        /** AudioManager.isMicrophoneMute. */
        val systemMuted: Boolean,
        /** Our own recording session is reported as silenced by the system. */
        val silenced: Boolean,
        /** How long every captured sample has been exactly zero (0 when no audio is flowing). */
        val zerosMs: Long,
        /** The recorder could not be opened or keeps failing. */
        val recorderFailing: Boolean,
    )

    /** Returns a human reason when the mic is off, or null when it looks fine. */
    fun reason(i: Inputs): String? = when {
        !i.permission -> "Microphone permission is turned off for VoiceDeck"
        i.systemMuted -> "The phone's microphone is muted"
        i.silenced -> "Android is blocking microphone access (privacy toggle)"
        i.zerosMs >= silenceMs -> "The microphone is only delivering silence (privacy toggle is probably off)"
        i.recorderFailing -> "The microphone could not be opened"
        else -> null
    }
}

/** Decides when to buzz and notify: immediately when the mic goes off, then every few minutes. */
class AlertPolicy {
    enum class Action { NONE, ALERT, CLEAR }

    private var wasOff = false
    private var lastAlertAt = NEVER

    fun next(now: Long, off: Boolean, repeatMs: Long): Action {
        if (!off) {
            val had = wasOff
            wasOff = false
            lastAlertAt = NEVER
            return if (had) Action.CLEAR else Action.NONE
        }
        wasOff = true
        if (lastAlertAt == NEVER || (repeatMs > 0 && now - lastAlertAt >= repeatMs)) {
            lastAlertAt = now
            return Action.ALERT
        }
        return Action.NONE
    }

    private companion object {
        const val NEVER = Long.MIN_VALUE
    }
}
