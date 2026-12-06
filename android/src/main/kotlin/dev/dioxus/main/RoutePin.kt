package dev.dioxus.main

import org.json.JSONException
import org.json.JSONObject

data class RoutePin(
    val route: String,
    val destination: String,
    val stop: String,
    val departureEpochMs: Long,
    val windowMs: Long,
    val lang: String = "zh"
) {
    fun toJson(): String = JSONObject()
        .put("route", route)
        .put("destination", destination)
        .put("stop", stop)
        .put("departureEpochMs", departureEpochMs)
        .put("windowMs", windowMs)
        .put("lang", lang)
        .toString()

    companion object {
        fun parse(json: String, now: Long = System.currentTimeMillis()): RoutePin {
            require(json.length <= 8192) { "payload too large" }
            try {
                val data = JSONObject(json)
                fun text(key: String): String {
                    val value = data.get(key)
                    require(value is String && value.isNotBlank() && value.length <= 256) { "invalid $key" }
                    return value
                }
                fun integer(key: String): Long {
                    val value = data.get(key)
                    require(value is Number && value.toDouble().isFinite() &&
                        value.toDouble() == value.toLong().toDouble()) { "invalid $key" }
                    return value.toLong()
                }
                val departure = integer("departureEpochMs")
                require(departure > now && departure - now <= 24 * 60 * 60 * 1000L) { "departure must be within 24 hours" }
                val window = if (data.has("windowMs")) integer("windowMs") else 15 * 60 * 1000L
                require(window in 1..24 * 60 * 60 * 1000L) { "invalid windowMs" }
                val lang = if (data.has("lang")) data.optString("lang") else "zh"
                require(lang == "zh" || lang == "en") { "invalid lang" }
                return RoutePin(text("route"), text("destination"), text("stop"), departure, window, lang)
            } catch (error: JSONException) {
                throw IllegalArgumentException("missing or malformed fields", error)
            }
        }
    }
}
