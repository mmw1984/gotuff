package dev.dioxus.main

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

class UnpinRouteReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        when (intent.action) {
            ACTION -> LiveUpdateNotifier.get(context).clear()
            ACTION_REFRESH -> LiveUpdateNotifier.get(context).refreshNow()
        }
    }

    companion object {
        const val ACTION = "com.marcow.gotuff.UNPIN_ROUTE"
        const val ACTION_REFRESH = "com.marcow.gotuff.REFRESH_PINNED_ROUTE"
    }
}
