package app.voicedeck.mobile

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != Intent.ACTION_BOOT_COMPLETED) return
        if (!Prefs(context).wantListening) return
        // Android does not let apps start a microphone service from the boot broadcast,
        // so ask for a single tap instead. MainActivity restarts listening when opened.
        Notifier.createChannels(context)
        Notifier.startPrompt(context, "Tap to start listening again after the reboot.")
    }
}
