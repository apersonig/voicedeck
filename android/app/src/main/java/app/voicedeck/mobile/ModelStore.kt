package app.voicedeck.mobile

import android.content.Context
import android.content.res.AssetManager
import java.io.File
import java.io.FileNotFoundException

/**
 * The Vosk speech model ships inside the APK under assets/model/ (see README / scripts/fetch_model.py).
 * Vosk needs real files, so it is copied to app storage once.
 */
object ModelStore {
    fun prepare(ctx: Context): File? {
        val dest = File(ctx.filesDir, "vosk-model")
        val marker = File(dest, ".ready")
        if (marker.exists()) return dest

        val top = ctx.assets.list("model") ?: return null
        if (top.isEmpty()) return null

        dest.deleteRecursively()
        copy(ctx.assets, "model", dest)
        marker.writeText("1")
        return dest
    }

    private fun copy(am: AssetManager, src: String, dst: File) {
        val kids = am.list(src) ?: emptyArray()
        if (kids.isEmpty()) {
            try {
                dst.parentFile?.mkdirs()
                am.open(src).use { input -> dst.outputStream().use { out -> input.copyTo(out) } }
            } catch (_: FileNotFoundException) {
                dst.mkdirs() // an empty directory, not a file
            }
        } else {
            dst.mkdirs()
            for (k in kids) copy(am, "$src/$k", File(dst, k))
        }
    }
}
