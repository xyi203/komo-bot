package dev.komo.android

import android.content.Context
import android.content.res.ColorStateList
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.text.InputType
import android.view.Gravity
import android.view.View
import android.view.inputmethod.EditorInfo
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.ScrollView
import android.widget.TextView
import dev.komo.android.Connection.Phase

/** 网页打开之前的那几步。 */
class ConnectView(context: Context, private val connection: Connection) : ScrollView(context) {
    private val column = LinearLayout(context).apply {
        orientation = LinearLayout.VERTICAL
        gravity = Gravity.CENTER
        setPadding(dp(28), dp(28), dp(28), dp(28))
    }

    /** 上次填的地址：没连上回到这一页时还在。 */
    private var typed: String? = null

    init {
        isFillViewport = true
        setBackgroundColor(context.getColor(R.color.surface))
        // 大屏上也只占中间一栏。
        val frame = object : FrameLayout(context) {
            override fun onMeasure(width: Int, height: Int) {
                val side = maxOf(0, (MeasureSpec.getSize(width) - dp(416)) / 2)
                setPadding(side, 0, side, 0)
                super.onMeasure(width, height)
            }
        }
        frame.addView(column, FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT))
        addView(frame, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
    }

    fun show(phase: Phase) {
        column.removeAllViews()
        when (phase) {
            is Phase.Welcome -> {
                message(R.string.sign_in_title, text(R.string.address_detail))
                val address = addressField()
                button(text(R.string.next)) { submit(address) }
                if (phase.problem != null) label(phase.problem, 16f, R.color.text, top = 16)
            }
            Phase.Connecting, is Phase.Browsing -> {
                spinner()
                label(text(R.string.connecting), 16f, R.color.muted, top = 16)
            }
            is Phase.Failed -> {
                message(R.string.failed_title, phase.reason)
                button(text(R.string.retry)) { connection.start() }
                if (connection.preset == null) link(R.string.switch_computer) { connection.welcome() }
            }
        }
    }

    private fun submit(address: EditText) {
        typed = address.text.toString()
        connection.connectTo(address.text.toString())
    }

    private fun addressField(): EditText {
        val view = EditText(context).apply {
            setText(typed ?: connection.address?.removePrefix("https://")?.removeSuffix("/"))
            hint = "komo.example.com"
            contentDescription = context.getString(R.string.address)
            textSize = 17f
            setTextColor(context.getColor(R.color.text))
            setHintTextColor(context.getColor(R.color.muted))
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
            imeOptions = EditorInfo.IME_ACTION_GO
            isSingleLine = true
            minHeight = dp(50)
            setPadding(dp(20), 0, dp(20), 0)
            background = GradientDrawable().apply {
                cornerRadius = dp(25).toFloat()
                setStroke(dp(1), context.getColor(R.color.muted))
            }
        }
        view.setOnEditorActionListener { _, _, _ ->
            submit(view)
            true
        }
        add(view, top = 0)
        return view
    }

    private fun message(title: Int, detail: String?) {
        label(text(title), 22f, R.color.text, top = 0).apply {
            typeface = Typeface.create(Typeface.DEFAULT, Typeface.BOLD)
            if (android.os.Build.VERSION.SDK_INT >= 28) isAccessibilityHeading = true
        }
        if (detail != null) label(detail, 16f, R.color.muted, top = 12)
        add(View(context), top = 18, height = 0)
    }

    private fun spinner() {
        val bar = ProgressBar(context).apply { indeterminateTintList = ColorStateList.valueOf(context.getColor(R.color.muted)) }
        column.addView(bar, LinearLayout.LayoutParams(dp(32), dp(32)))
    }

    private fun label(value: String, size: Float, color: Int, top: Int): TextView {
        val view = TextView(context).apply {
            text = value
            textSize = size
            gravity = Gravity.CENTER
            setTextColor(context.getColor(color))
            setLineSpacing(0f, 1.2f)
        }
        add(view, top)
        return view
    }

    private fun button(value: String, enabled: Boolean = true, action: () -> Unit) {
        val pill = GradientDrawable().apply {
            cornerRadius = dp(25).toFloat()
            setColor(context.getColor(R.color.text))
        }
        val view = label(value, 17f, R.color.surface, top = 10).apply {
            background = RippleDrawable(ColorStateList.valueOf(context.getColor(R.color.muted)), pill, null)
            minHeight = dp(50)
            setPadding(dp(20), dp(10), dp(20), dp(10))
            typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
            alpha = if (enabled) 1f else 0.4f
        }
        pressable(view, action)
        view.isEnabled = enabled
    }

    private fun link(title: Int, action: () -> Unit) {
        val view = label(text(title), 16f, R.color.muted, top = 6).apply {
            minHeight = dp(48)
        }
        pressable(view, action)
    }

    private fun pressable(view: TextView, action: () -> Unit) {
        view.setOnClickListener { action() }
        view.accessibilityDelegate = object : AccessibilityDelegate() {
            override fun onInitializeAccessibilityNodeInfo(host: View, info: android.view.accessibility.AccessibilityNodeInfo) {
                super.onInitializeAccessibilityNodeInfo(host, info)
                info.className = "android.widget.Button"
            }
        }
    }

    private fun add(view: View, top: Int, height: Int = LinearLayout.LayoutParams.WRAP_CONTENT) {
        column.addView(view, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, height).apply { topMargin = dp(top) })
    }

    private fun text(id: Int) = context.getString(id)
    private fun dp(value: Int) = (value * resources.displayMetrics.density).toInt()
}
