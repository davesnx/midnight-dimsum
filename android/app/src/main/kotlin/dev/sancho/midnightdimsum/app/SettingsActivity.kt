package dev.sancho.midnightdimsum.app

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.provider.Settings
import android.widget.Button
import android.widget.LinearLayout
import android.widget.RadioButton
import android.widget.RadioGroup
import android.widget.Switch
import android.widget.TextView
import dev.sancho.midnightdimsum.MidnightDimsum

class SettingsActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val prefs = prefs(this)
        val pad = (16 * resources.displayMetrics.density).toInt()
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(pad, pad * 3, pad, pad)
        }
        root.addView(TextView(this).apply { setText(R.string.page_colours) })
        val group = RadioGroup(this)
        MidnightDimsum.themes.forEachIndexed { i, theme ->
            group.addView(RadioButton(this).apply {
                id = i + 1
                text = theme.name
            })
        }
        group.check(prefs.getInt(THEME, 0) + 1)
        group.setOnCheckedChangeListener { _, id -> prefs.edit().putInt(THEME, id - 1).apply() }
        root.addView(group)
        root.addView(Switch(this).apply {
            setText(R.string.red_filter)
            isChecked = prefs.getBoolean(RED_FILTER, false)
            setOnCheckedChangeListener { _, on -> prefs.edit().putBoolean(RED_FILTER, on).apply() }
        })
        root.addView(Button(this).apply {
            setText(R.string.open_settings)
            setOnClickListener { startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)) }
        })
        setContentView(root)
    }

    companion object {
        const val THEME = "theme"
        const val RED_FILTER = "redFilter"
        fun prefs(context: Context) = context.getSharedPreferences("settings", Context.MODE_PRIVATE)
    }
}
