package dev.dioxus.main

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
import kotlin.math.ceil

class LiveUpdateNotifier private constructor(private val context: Context) {
    val unpinEvents = UnpinEvents()
    private val manager = context.getSystemService(NotificationManager::class.java)
    private val main = Handler(Looper.getMainLooper())
    private var pinned: RoutePin? = null
    private val refresh = object : Runnable {
        override fun run() {
            val route = pinned ?: return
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
                main.postDelayed(this, minOf(20_000L, remaining))
            } catch (_: SecurityException) {
                clear()
            }
        }
    }

    fun pin(route: RoutePin) {
        clear(notifyWebView = false)
        if (Build.VERSION.SDK_INT >= 26) {
            manager.createNotificationChannel(NotificationChannel(
                CHANNEL, "Pinned departure", NotificationManager.IMPORTANCE_LOW
            ))
        }
        pinned = route
        refresh.run()
    }

    fun clear(notifyWebView: Boolean = true) {
        pinned = null
        main.removeCallbacks(refresh)
        manager.cancel(ID)
        if (notifyWebView) unpinEvents.dispatch()
    }

    @Suppress("DEPRECATION")
    private fun notification(route: RoutePin, remaining: Long): Notification {
        val builder = if (Build.VERSION.SDK_INT >= 26) Notification.Builder(context, CHANNEL)
            else Notification.Builder(context)
        val accent = if (Build.VERSION.SDK_INT >= 31) context.getColor(android.R.color.system_accent1_500)
            else Color.rgb(0, 105, 92)
        val progress = (((route.windowMs - remaining).coerceIn(0, route.windowMs).toDouble() /
            route.windowMs) * 1000).toInt()
        val minutes = ceil(remaining / 60_000.0).toInt()
        val cancel = PendingIntent.getBroadcast(context, 0,
            Intent(context, UnpinRouteReceiver::class.java).setAction(UnpinRouteReceiver.ACTION),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
        builder.setSmallIcon(android.R.drawable.ic_dialog_info)
            .setContentTitle("${route.route} → ${route.destination}")
            .setContentText("${route.stop} · $minutes min")
            .setCategory(Notification.CATEGORY_PROGRESS)
            .setColor(accent)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setWhen(route.departureEpochMs)
            .setShowWhen(true)
            .setUsesChronometer(true)
            .setChronometerCountDown(true)
            .setDeleteIntent(cancel)
            .addAction(Notification.Action.Builder(
                Icon.createWithResource(context, android.R.drawable.ic_menu_close_clear_cancel),
                "取消釘選", cancel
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
                .setRequestPromotedOngoing(true)
            // No shortCriticalText: it has the highest chip precedence and
            // would replace SystemUI's live countdown chronometer with a
            // stale app-generated minute label.
        } else {
            builder.setProgress(1000, progress, false)
        }
        return builder.build()
    }

    companion object {
        private const val CHANNEL = "hk_departure"
        private const val ID = 1701
        private var instance: LiveUpdateNotifier? = null
        fun get(context: Context): LiveUpdateNotifier = instance ?: LiveUpdateNotifier(context.applicationContext)
            .also { instance = it }
    }
}
