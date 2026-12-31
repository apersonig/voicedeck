package app.voicedeck.mobile

import android.content.Context
import org.json.JSONObject

private const val WAKE_MIGRATED = "wakeListV1"
private val OLD_WAKE_SETTINGS = setOf("hey computer", "hey jarvis", "hey friday") + VoiceEngine.DEFAULT_WAKE_WORDS

/** Settings stored privately inside the app's own storage. */
class Prefs(ctx: Context) {
    private val sp = ctx.applicationContext.getSharedPreferences("voicedeck", Context.MODE_PRIVATE)

    init {
        migrateWake()
    }

    /** One-time move to "jarvis, friday": old "hey ..." defaults and single-word setups get both
     *  wake words. After this, the user's own list is kept as typed. */
    private fun migrateWake() {
        if (sp.getBoolean(WAKE_MIGRATED, false)) return
        val saved = sp.getString("wake", null)?.let { VoiceEngine.parseWakeWords(it).joinToString(", ") }
        val upgraded = if (saved == null || saved in OLD_WAKE_SETTINGS) VoiceEngine.DEFAULT_WAKE_SETTING else saved
        sp.edit().putString("wake", upgraded).putBoolean(WAKE_MIGRATED, true).apply()
    }

    /** One or more PC hosts, comma separated (e.g. your Windows and macOS Tailscale names). */
    var hosts: String
        get() = sp.getString("hosts", "") ?: ""
        set(v) = sp.edit().putString("hosts", v).apply()

    var port: Int
        get() = sp.getInt("port", 8765)
        set(v) = sp.edit().putInt("port", v).apply()

    var token: String
        get() = sp.getString("token", "") ?: ""
        set(v) = sp.edit().putString("token", v).apply()

    /** Stable random id for this install. Two phones with the same model stay separate. */
    val deviceId: String
        get() {
            val saved = sp.getString("deviceId", "") ?: ""
            if (saved.isNotEmpty()) return saved
            val id = java.util.UUID.randomUUID().toString()
            sp.edit().putString("deviceId", id).apply()
            return id
        }

    var wake: String
        get() = VoiceEngine.parseWakeWords(sp.getString("wake", null) ?: VoiceEngine.DEFAULT_WAKE_SETTING)
            .joinToString(", ")
        set(v) = sp.edit().putString("wake", v).apply()

    /** Minutes between "mic is off" reminders while it stays off. 0 = remind once. */
    var remindMinutes: Int
        get() = sp.getInt("remind", 2)
        set(v) = sp.edit().putInt("remind", v).apply()

    /** After one command, keep listening for 5 seconds without a wake word. */
    var followUp: Boolean
        get() = sp.getBoolean("followUp", false)
        set(v) = sp.edit().putBoolean("followUp", v).apply()

    /** AI pass-through: after the wake word, anything said becomes a screen-agent task. */
    var passthrough: Boolean
        get() = sp.getBoolean("passthrough", false)
        set(v) = sp.edit().putBoolean("passthrough", v).apply()

    /** Hardware (MAC) addresses of the PC, comma separated. Filled in from the PC; can be typed in. */
    var macs: String
        get() = sp.getString("macs", "") ?: ""
        set(v) = sp.edit().putString("macs", v).apply()

    fun macList(): List<String> = macs.split(',', ';', '\n').map { it.trim() }.filter { it.isNotEmpty() }

    var wantListening: Boolean
        get() = sp.getBoolean("want", false)
        set(v) = sp.edit().putBoolean("want", v).apply()

    /** Last command list received from the PC, so listening works before the first connect. */
    var phrases: List<String>
        get() = (sp.getString("phrases", "") ?: "").split('\n').filter { it.isNotBlank() }
        set(v) = sp.edit().putString("phrases", v.joinToString("\n")).apply()

    /** Token per host, filled in by pairing so each OS of a dual-boot PC can have its own. */
    var peers: Map<String, String>
        get() = runCatching {
            val o = JSONObject(sp.getString("peers", "{}") ?: "{}")
            o.keys().asSequence().associateWith { o.getString(it) }
        }.getOrDefault(emptyMap())
        set(v) = sp.edit().putString("peers", JSONObject(v).toString()).apply()

    /** Port per host, from the pairing sound. Hosts added by hand use [port]. */
    var peerPorts: Map<String, Int>
        get() = runCatching {
            val o = JSONObject(sp.getString("peerPorts", "{}") ?: "{}")
            o.keys().asSequence().associateWith { o.getInt(it) }
        }.getOrDefault(emptyMap())
        set(v) = sp.edit().putString("peerPorts", JSONObject(v).toString()).apply()

    fun tokenFor(host: String): String = peers[host] ?: token

    /** True when some host can be tried, either the shared token or a paired one. */
    fun hasAnyToken(): Boolean = token.isNotEmpty() || peers.isNotEmpty()

    fun portFor(host: String): Int = peerPorts[host] ?: port

    fun addPeer(host: String, tok: String, atPort: Int) {
        peers = peers + (host to tok)
        peerPorts = peerPorts + (host to atPort)
        if (host !in hostList()) hosts = (hostList() + host).joinToString(", ")
    }

    fun hostList(): List<String> =
        hosts.split(',', ';', ' ', '\n').map { it.trim() }.filter { it.isNotEmpty() }
}
