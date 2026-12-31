package app.voicedeck.mobile

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Bundle
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.content.ContextCompat
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import android.widget.Toast

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContent {
            VoiceDeckTheme {
                Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                    Screen()
                }
            }
        }
        handleShare(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleShare(intent)
    }

    /** Text or a link shared from another app goes to the PC to be typed. */
    private fun handleShare(intent: Intent?) {
        if (intent?.action != Intent.ACTION_SEND) return
        val text = intent.getStringExtra(Intent.EXTRA_TEXT)?.trim().orEmpty()
        if (text.isEmpty()) return
        if (!Bus.state.value.running) {
            Toast.makeText(this, "Start listening first, then share again.", Toast.LENGTH_LONG).show()
            return
        }
        ListenService.sendText(this, text)
        Toast.makeText(this, "Sent to PC", Toast.LENGTH_SHORT).show()
        intent.removeExtra(Intent.EXTRA_TEXT)
    }

    override fun onResume() {
        super.onResume()
        // Recovers after a reboot, a crash or a revoked-then-restored permission.
        val ui = Bus.state.value
        val micGranted = ContextCompat.checkSelfPermission(this, Manifest.permission.RECORD_AUDIO) ==
            PackageManager.PERMISSION_GRANTED
        if (Prefs(this).wantListening && !ui.running) {
            ListenService.start(this)
        } else if (ui.running && !ui.micService && micGranted) {
            // The service started before the permission was granted, so it cannot hear you in the
            // background. Restarting it while the app is visible gives it the microphone type.
            ListenService.reload(this)
        }
    }
}

@Composable
private fun Screen() {
    val ctx = LocalContext.current
    val prefs = remember { Prefs(ctx) }
    val ui by Bus.state.collectAsStateWithLifecycle()

    var hosts by remember { mutableStateOf(prefs.hosts) }
    var port by remember { mutableStateOf(prefs.port.toString()) }
    var token by remember { mutableStateOf(prefs.token) }
    var wake by remember { mutableStateOf(prefs.wake) }
    var remind by remember { mutableStateOf(prefs.remindMinutes.toString()) }
    var follow by remember { mutableStateOf(prefs.followUp) }
    var macs by remember { mutableStateOf(prefs.macs) }
    var task by remember { mutableStateOf("") }
    var typed by remember { mutableStateOf("") }
    var startAfterGrant by remember { mutableStateOf(false) }

    LaunchedEffect(ui.macs) {
        // The PC reports its hardware address on connect; show the merged list in the field.
        if (ui.macs.isNotEmpty()) macs = prefs.macs
    }

    LaunchedEffect(ui.pairStatus) {
        if (ui.pairStatus.startsWith("Paired")) hosts = prefs.hosts
    }

    fun save() {
        prefs.hosts = hosts
        prefs.port = port.toIntOrNull() ?: 8765
        prefs.token = token.trim()
        prefs.wake = VoiceEngine.parseWakeWords(wake).joinToString(", ")
        wake = prefs.wake
        prefs.remindMinutes = (remind.toIntOrNull() ?: 2).coerceIn(0, 60)
        prefs.followUp = follow
        prefs.macs = macs.trim()
        if (ui.running) ListenService.reload(ctx)
        Toast.makeText(ctx, "Saved", Toast.LENGTH_SHORT).show()
    }

    // If Start was pressed without the microphone permission, start as soon as it is granted.
    val askPermissions = rememberLauncherForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { granted ->
        if (startAfterGrant) {
            startAfterGrant = false
            if (granted[Manifest.permission.RECORD_AUDIO] == true) {
                save()
                ListenService.start(ctx)
            }
        }
    }

    Column(
        Modifier
            .fillMaxSize()
            .statusBarsPadding()
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 20.dp, vertical = 16.dp),
    ) {
        Text("VoiceDeck", style = MaterialTheme.typography.headlineSmall)
        Text(
            if (ui.running) "Running" else "Stopped",
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )

        Column(Modifier.padding(top = 12.dp)) {
            HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
            StatusRow("Microphone", micText(ui), bad = ui.mic == MicState.OFF)
            StatusRow("PC", linkText(ui, prefs.hostList().isEmpty() || !prefs.hasAnyToken()))
            StatusRow("AI passthrough", if (ui.passthrough) "On: say the wake word, then anything" else "Off")
            StatusRow("Now", ui.stage)
            StatusRow("Last heard", ui.lastHeard.ifEmpty { "nothing yet" })
            StatusRow("Last result", ui.lastResult.ifEmpty { "none" })
            if (!ui.modelReady) {
                StatusRow("Speech model", "Missing. Add it to app/src/main/assets/model and rebuild (see README).", bad = true)
            }
            if (ui.error.isNotEmpty()) StatusRow("Problem", ui.error, bad = true)
        }

        Row(Modifier.padding(top = 16.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            if (ui.running) {
                OutlinedButton(onClick = { ListenService.stop(ctx) }) { Text("Stop") }
            } else {
                Button(onClick = {
                    val granted = ContextCompat.checkSelfPermission(ctx, Manifest.permission.RECORD_AUDIO) ==
                        PackageManager.PERMISSION_GRANTED
                    if (!granted) {
                        // Start only after the microphone is allowed, otherwise Android silences it in the background.
                        startAfterGrant = true
                        askPermissions.launch(arrayOf(Manifest.permission.RECORD_AUDIO, Manifest.permission.POST_NOTIFICATIONS))
                    } else {
                        save()
                        ListenService.start(ctx)
                    }
                }) { Text("Start listening") }
            }
            OutlinedButton(onClick = {
                startAfterGrant = false
                askPermissions.launch(arrayOf(Manifest.permission.RECORD_AUDIO, Manifest.permission.POST_NOTIFICATIONS))
            }) { Text("Grant permissions") }
        }

        Text("Screen agent", style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(top = 28.dp, bottom = 8.dp))
        Text(
            if (ui.agentStatus.isEmpty()) {
                "Say \"load model\" first. Then say \"agent\" and the task, or type it here."
            } else {
                "${ui.agentStatus.replaceFirstChar { it.uppercase() }}: ${ui.agentMessage}"
            },
            style = MaterialTheme.typography.bodyMedium,
            color = if (ui.agentStatus == "failed") MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(bottom = 8.dp),
        )
        Field("Task for the agent", task, { task = it }, hint = "e.g. open Spotify and play my liked songs")
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Button(
                enabled = task.isNotBlank() && ui.running,
                onClick = { ListenService.send(ctx, "agent ${task.trim()}") },
            ) { Text("Run") }
            OutlinedButton(onClick = { ListenService.send(ctx, "stop agent") }) { Text("Stop agent") }
        }
        if (ui.agentStatus == "paused") {
            Row(Modifier.padding(top = 8.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Button(onClick = { ListenService.send(ctx, "approve") }) { Text("Approve") }
                OutlinedButton(onClick = { ListenService.send(ctx, "reject") }) { Text("Reject") }
            }
        }

        Text("Send a command", style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(top = 24.dp, bottom = 8.dp))
        Text(
            "Use this when speech mishears you. The text goes to the PC exactly like a spoken command. You can also share text or a link from another app to VoiceDeck; the PC types it into the active window.",
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(bottom = 8.dp),
        )
        Field("Command", typed, { typed = it }, hint = "e.g. pause, next song, lights off")
        Button(
            enabled = typed.isNotBlank() && ui.running,
            onClick = {
                ListenService.send(ctx, typed.trim())
                typed = ""
            },
        ) { Text("Send") }

        Text("Commands", style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(top = 28.dp, bottom = 4.dp))
        val spoken = prefs.phrases.ifEmpty { VoiceEngine.DEFAULT_PHRASES } + VoiceEngine.LOCAL
        Text(
            "Say ${VoiceEngine.quotedWakeWords(prefs.wake)}, then one of these. For \"agent\", \"kill\" or \"timer\", add the words after the buzz.",
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(bottom = 8.dp),
        )
        spoken.forEach { Text(it, style = MaterialTheme.typography.bodyLarge, modifier = Modifier.padding(vertical = 3.dp)) }

        Text("Connection", style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(top = 28.dp, bottom = 8.dp))
        OutlinedButton(onClick = {
            val granted = ContextCompat.checkSelfPermission(ctx, Manifest.permission.RECORD_AUDIO) ==
                PackageManager.PERMISSION_GRANTED
            if (!granted) {
                askPermissions.launch(arrayOf(Manifest.permission.RECORD_AUDIO, Manifest.permission.POST_NOTIFICATIONS))
            } else {
                PairBridge.start(ctx)
            }
        }) { Text("Pair by sound") }
        Text(
            ui.pairStatus.ifEmpty { "Tap this, then press \"Pair a phone by sound\" in the PC app and hold the phone near its speakers. The sound is a 56k-style modem call with a one-time code. The PC sends your own token over the network after it hears the call." },
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(top = 6.dp, bottom = 12.dp),
        )
        Field("PC hosts (comma separated)", hosts, { hosts = it }, hint = "e.g. desk-win, desk-mac")
        Field("Port", port, { port = it }, hint = "Paired PCs keep their own port.", keyboard = KeyboardType.Number)
        Field("PC hardware address (for waking it)", macs, { macs = it }, hint = "filled in automatically after connecting")
        OutlinedButton(
            onClick = {
                prefs.macs = macs.trim()
                Thread {
                    val msg = WakeOnLan.wake(prefs.macList())
                    Bus.update { it.copy(lastResult = msg) }
                }.start()
            },
            modifier = Modifier.padding(bottom = 8.dp),
        ) { Text("Wake PC") }
        Field("Manual token (optional)", token, { token = it }, secret = true)

        Text("Voice", style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(top = 20.dp, bottom = 8.dp))
        Field("Wake words (comma separated)", wake, { wake = it }, hint = "e.g. jarvis, friday")
        OutlinedButton(
            onClick = { follow = !follow },
            modifier = Modifier.padding(top = 4.dp),
        ) { Text(if (follow) "Follow-up listening: on" else "Follow-up listening: off") }
        Text(
            "When on, VoiceDeck listens for 5 more seconds after a command, without a wake word. Say \"stop\" to end it. It uses more battery.",
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(top = 4.dp, bottom = 4.dp),
        )
        Field("Re-remind every N minutes when mic is off (0 = once)", remind, { remind = it }, keyboard = KeyboardType.Number)

        Button(onClick = { save() }, modifier = Modifier.padding(top = 12.dp)) { Text("Save settings") }

        Text("Keeping it alive", style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(top = 28.dp, bottom = 8.dp))
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            OutlinedButton(onClick = {
                ctx.startActivity(
                    Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:${ctx.packageName}")),
                )
            }) { Text("Battery: unrestricted") }
            OutlinedButton(onClick = {
                ctx.startActivity(
                    Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:${ctx.packageName}")),
                )
            }) { Text("App settings") }
        }
    }
}

private fun micText(ui: UiState) = when (ui.mic) {
    MicState.UNKNOWN -> "Not checked yet"
    MicState.OK -> "On"
    MicState.OFF -> "OFF: ${ui.micReason}"
}

private fun linkText(ui: UiState, notConfigured: Boolean) = when {
    notConfigured && !ui.running -> "Not configured"
    ui.link == LinkState.CONNECTED -> "Connected to ${ui.linkHost}"
    ui.link == LinkState.CONNECTING -> "Connecting to ${ui.linkHost}"
    notConfigured -> "Not configured: set host and token"
    else -> "Offline, retrying"
}

@Composable
private fun StatusRow(label: String, value: String, bad: Boolean = false) {
    Column(Modifier.fillMaxWidth().padding(vertical = 10.dp)) {
        Text(label, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        Text(
            value,
            style = MaterialTheme.typography.bodyLarge,
            color = if (bad) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onBackground,
        )
    }
    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
}

@Composable
private fun Field(
    label: String,
    value: String,
    onChange: (String) -> Unit,
    hint: String? = null,
    keyboard: KeyboardType = KeyboardType.Text,
    secret: Boolean = false,
) {
    OutlinedTextField(
        value = value,
        onValueChange = onChange,
        label = { Text(label) },
        placeholder = hint?.let { { Text(it) } },
        singleLine = true,
        keyboardOptions = KeyboardOptions(keyboardType = keyboard),
        visualTransformation = if (secret) PasswordVisualTransformation() else androidx.compose.ui.text.input.VisualTransformation.None,
        modifier = Modifier.fillMaxWidth().padding(bottom = 8.dp),
    )
}
