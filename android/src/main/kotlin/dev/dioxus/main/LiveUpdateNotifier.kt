package dev.dioxus.main

import android.app.AlarmManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.graphics.drawable.Icon
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock

class LiveUpdateNotifier private constructor(private val context: Context) {
    val unpinEvents = UnpinEvents()
    private val manager = context.getSystemService(NotificationManager::class.java)
    private val alarmManager = context.getSystemService(AlarmManager::class.java)
    private val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
    private val main = Handler(Looper.getMainLooper())
    @Volatile private var pinned: RoutePin? = null
    private val refresh = object : Runnable {
        override fun run() {
            main.removeCallbacks(this)
            val route = pinned ?: restorePinned() ?: run {
                clear(notifyWebView = false)
                return
            }
            val remaining = route.departureEpochMs - System.currentTimeMillis()
            if (remaining <= 0) {
                clear()
                return
            }
            if (Build.VERSION.SDK_INT >= 24 && !manager.areNotificationsEnabled()) {
                clear()
                return
            }
            try {
                manager.notify(ID, notification(route, remaining))
                main.postDelayed(this, nextRefreshDelayMs(remaining))
                scheduleBackgroundRefresh(remaining)
            } catch (_: SecurityException) {
                clear()
            }
        }
    }

    fun pin(route: RoutePin) {
        clear(notifyWebView = false)
        if (Build.VERSION.SDK_INT >= 26) {
            manager.createNotificationChannel(NotificationChannel(
                CHANNEL,
                if (route.lang == "en") "Pinned departure" else "釘選班次",
                NotificationManager.IMPORTANCE_LOW
            ))
        }
        pinned = route
        runCatching { prefs.edit().putString(KEY_PIN, route.toJson()).apply() }
        refresh.run()
    }

    fun refreshNow() {
        refresh.run()
    }

    fun hasActivePin(now: Long = System.currentTimeMillis()): Boolean {
        val route = pinned ?: restorePinned() ?: return false
        if (route.departureEpochMs <= now) {
            if (Looper.myLooper() == Looper.getMainLooper()) {
                clear(notifyWebView = false)
            } else {
                main.post { clear(notifyWebView = false) }
            }
            return false
        }
        return true
    }

    fun clear(notifyWebView: Boolean = true) {
        pinned = null
        runCatching { prefs.edit().remove(KEY_PIN).apply() }
        main.removeCallbacks(refresh)
        runCatching { alarmManager?.cancel(refreshAlarmIntent()) }
        manager.cancel(ID)
        if (notifyWebView) unpinEvents.dispatch()
    }

    private fun restorePinned(): RoutePin? {
        val raw = runCatching { prefs.getString(KEY_PIN, null) }.getOrNull() ?: return null
        val restored = runCatching { RoutePin.parse(raw) }.getOrNull()
        pinned = restored
        return restored
    }

    private fun refreshAlarmIntent(): PendingIntent = PendingIntent.getBroadcast(
        context,
        REFRESH_REQUEST_CODE,
        Intent(context, UnpinRouteReceiver::class.java).setAction(UnpinRouteReceiver.ACTION_REFRESH),
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
    )

    private fun scheduleBackgroundRefresh(remaining: Long) {
        val triggerAt = SystemClock.elapsedRealtime() + nextLabelBoundaryDelayMs(remaining)
        val pending = refreshAlarmIntent()
        runCatching {
            if (Build.VERSION.SDK_INT >= 23) {
                alarmManager?.setAndAllowWhileIdle(AlarmManager.ELAPSED_REALTIME, triggerAt, pending)
            } else {
                alarmManager?.set(AlarmManager.ELAPSED_REALTIME, triggerAt, pending)
            }
        }
    }

    @Suppress("DEPRECATION")
    private fun notification(route: RoutePin, remaining: Long): Notification {
        val builder = if (Build.VERSION.SDK_INT >= 26) Notification.Builder(context, CHANNEL)
            else Notification.Builder(context)
        val accent = if (Build.VERSION.SDK_INT >= 31) context.getColor(android.R.color.system_accent1_500)
            else Color.rgb(0, 105, 92)
        val progress = (((route.windowMs - remaining).coerceIn(0, route.windowMs).toDouble() /
            route.windowMs) * 1000).toInt()
        val etaLabel = formatEtaLabel(remaining, route.lang)
        val cancel = PendingIntent.getBroadcast(context, 0,
            Intent(context, UnpinRouteReceiver::class.java).setAction(UnpinRouteReceiver.ACTION),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
        builder.setSmallIcon(android.R.drawable.ic_dialog_info)
            .setContentTitle("${route.route} → ${route.destination}")
            .setContentText("${route.stop} · $etaLabel")
            .setCategory(Notification.CATEGORY_PROGRESS)
            .setColor(accent)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setShowWhen(false)
            .setDeleteIntent(cancel)
            .addAction(Notification.Action.Builder(
                Icon.createWithResource(context, android.R.drawable.ic_menu_close_clear_cancel),
                if (route.lang == "en") "Unpin departure" else "取消釘選", cancel
            ).build())
        context.packageManager.getLaunchIntentForPackage(context.packageName)?.let {
            builder.setContentIntent(PendingIntent.getActivity(context, 0, it,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE))
        }
        if (Build.VERSION.SDK_INT >= 26) builder.setTimeoutAfter(remaining)
        if (Build.VERSION.SDK_INT >= 36) {
            val segment = Notification.ProgressStyle.Segment(1000).setColor(accent)
            if (Build.VERSION.SDK_INT >= 37) segment.setSemanticStyle(Notification.SEMANTIC_STYLE_INFO)
            builder.setStyle(Notification.ProgressStyle()
                .setProgressSegments(listOf(segment))
                .setProgress(progress)
                .setProgressTrackerIcon(Icon.createWithResource(context, android.R.drawable.ic_menu_directions)))
                .setShortCriticalText(etaLabel)
                .setRequestPromotedOngoing(true)
        } else {
            builder.setProgress(1000, progress, false)
        }
        return builder.build()
    }

    companion object {
        private const val CHANNEL = "hk_departure"
        private const val PREFS_NAME = "hk_live_update_pin"
        private const val KEY_PIN = "pinned_route"
        private const val ID = 1701
        private const val REFRESH_REQUEST_CODE = 1
        private const val REFRESH_INTERVAL_MS = 20_000L
        private const val MINUTE_MS = 60_000L
        private const val MINUTE_BOUNDARY_BUFFER_MS = 50L
        private var instance: LiveUpdateNotifier? = null
        fun get(context: Context): LiveUpdateNotifier = instance ?: LiveUpdateNotifier(context.applicationContext)
            .also { instance = it }

        // Match src/api/mod.rs `minutes_until_at`: truncate to whole seconds,
        // then round half away from zero so notification ETA matches the app.
        internal fun roundedMinutes(remainingMs: Long): Int {
            val seconds = (remainingMs.coerceAtLeast(0L)) / 1_000L
            return ((seconds + 30L) / 60L).toInt()
        }

        internal fun formatEtaLabel(remainingMs: Long, lang: String = "zh"): String {
            val minutes = roundedMinutes(remainingMs)
            if (lang == "en") {
                if (minutes <= 0) return "Now"
                if (minutes < 60) return "${minutes}min"
                val hours = minutes / 60
                val mins = minutes % 60
                return if (mins == 0) "${hours}h" else "${hours}h${mins}m"
            }
            if (minutes <= 0) return "而家"
            if (minutes < 60) return "${minutes}分鐘"
            val hours = minutes / 60
            val mins = minutes % 60
            return if (mins == 0) "${hours}小時" else "${hours}小時${mins}分鐘"
        }

        internal fun nextLabelBoundaryDelayMs(remainingMs: Long): Long {
            if (remainingMs <= 0L) return 1L
            val minutes = roundedMinutes(remainingMs)
            if (minutes <= 0) return remainingMs
            val thresholdMs = minutes * MINUTE_MS - 30_000L
            val untilFlip = (remainingMs - thresholdMs).coerceAtLeast(1L)
            return minOf(untilFlip + MINUTE_BOUNDARY_BUFFER_MS, remainingMs).coerceAtLeast(1L)
        }

        internal fun nextRefreshDelayMs(remainingMs: Long): Long =
            minOf(REFRESH_INTERVAL_MS, nextLabelBoundaryDelayMs(remainingMs))
    }
}
