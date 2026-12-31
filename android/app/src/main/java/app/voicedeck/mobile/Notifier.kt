package app.voicedeck.mobile

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import androidx.core.app.NotificationCompat

object Notifier {
    const val ONGOING_ID = 1
    const val ALERT_ID = 2
    const val PROMPT_ID = 3
    const val AGENT_ID = 4
    const val REMIND_ID = 5

    private const val CH_LISTEN = "listening"
    private const val CH_ALERT = "mic_alert"
    private const val CH_PROMPT = "prompt"
    private const val CH_AGENT = "agent"
    private const val CH_REMIND = "reminders"

    fun createChannels(ctx: Context) {
        val nm = ctx.getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(
            NotificationChannel(CH_LISTEN, "Listening status", NotificationManager.IMPORTANCE_LOW)
                .apply { setShowBadge(false) },
        )
        nm.createNotificationChannel(
            NotificationChannel(CH_ALERT, "Microphone is off", NotificationManager.IMPORTANCE_HIGH).apply {
                description = "Reminds you to turn the microphone back on"
                enableVibration(true)
                vibrationPattern = longArrayOf(0, 500, 200, 500, 200, 500)
            },
        )
        nm.createNotificationChannel(
            NotificationChannel(CH_PROMPT, "Start reminders", NotificationManager.IMPORTANCE_HIGH),
        )
        nm.createNotificationChannel(
            NotificationChannel(CH_AGENT, "Screen agent", NotificationManager.IMPORTANCE_HIGH).apply {
                description = "Approval requests and results from the screen agent"
            },
        )
        nm.createNotificationChannel(
            NotificationChannel(CH_REMIND, "Timers and reminders", NotificationManager.IMPORTANCE_HIGH).apply {
                description = "Rings when a timer or reminder on the PC finishes"
            },
        )
    }

    private fun openApp(ctx: Context): PendingIntent = PendingIntent.getActivity(
        ctx, 0,
        Intent(ctx, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )

    fun ongoing(ctx: Context, text: String): Notification {
        val stop = PendingIntent.getService(
            ctx, 1,
            Intent(ctx, ListenService::class.java).setAction(ListenService.ACTION_STOP),
            PendingIntent.FLAG_IMMUTABLE,
        )
        return NotificationCompat.Builder(ctx, CH_LISTEN)
            .setSmallIcon(R.drawable.ic_stat_mic)
            .setContentTitle("VoiceDeck")
            .setContentText(text)
            .setContentIntent(openApp(ctx))
            .addAction(0, "Stop", stop)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setSilent(true)
            .build()
    }

    fun micAlert(ctx: Context, reason: String) {
        val n = NotificationCompat.Builder(ctx, CH_ALERT)
            .setSmallIcon(R.drawable.ic_stat_mic)
            .setContentTitle("Microphone is off")
            .setContentText("$reason. VoiceDeck can't hear you.")
            .setStyle(NotificationCompat.BigTextStyle().bigText("$reason. VoiceDeck can't hear you until it is turned back on."))
            .setContentIntent(openApp(ctx))
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setCategory(NotificationCompat.CATEGORY_REMINDER)
            .setAutoCancel(true)
            .build()
        ctx.getSystemService(NotificationManager::class.java).notify(ALERT_ID, n)
    }

    fun clearMicAlert(ctx: Context) {
        ctx.getSystemService(NotificationManager::class.java).cancel(ALERT_ID)
    }

    fun agent(ctx: Context, title: String, text: String) {
        val n = NotificationCompat.Builder(ctx, CH_AGENT)
            .setSmallIcon(R.drawable.ic_stat_mic)
            .setContentTitle(title)
            .setContentText(text)
            .setStyle(NotificationCompat.BigTextStyle().bigText(text))
            .setContentIntent(openApp(ctx))
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setAutoCancel(true)
            .build()
        ctx.getSystemService(NotificationManager::class.java).notify(AGENT_ID, n)
    }

    fun reminder(ctx: Context, title: String, text: String) {
        val n = NotificationCompat.Builder(ctx, CH_REMIND)
            .setSmallIcon(R.drawable.ic_stat_mic)
            .setContentTitle(title)
            .setContentText(text)
            .setStyle(NotificationCompat.BigTextStyle().bigText(text))
            .setContentIntent(openApp(ctx))
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setCategory(NotificationCompat.CATEGORY_ALARM)
            .setAutoCancel(true)
            .build()
        ctx.getSystemService(NotificationManager::class.java).notify(REMIND_ID, n)
    }

    /** Android 14+ does not allow a microphone service to start by itself, so ask for one tap. */
    fun startPrompt(ctx: Context, text: String) {
        val n = NotificationCompat.Builder(ctx, CH_PROMPT)
            .setSmallIcon(R.drawable.ic_stat_mic)
            .setContentTitle("VoiceDeck is not listening")
            .setContentText(text)
            .setContentIntent(openApp(ctx))
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setAutoCancel(true)
            .build()
        ctx.getSystemService(NotificationManager::class.java).notify(PROMPT_ID, n)
    }
}
