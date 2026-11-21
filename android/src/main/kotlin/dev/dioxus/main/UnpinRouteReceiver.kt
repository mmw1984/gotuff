package dev.dioxus.main

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

class UnpinRouteReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action == ACTION) LiveUpdateNotifier.get(context).clear()
    }

    companion object {
        const val ACTION = "com.mmw1984.hktransit.UNPIN_ROUTE"
    }
}
