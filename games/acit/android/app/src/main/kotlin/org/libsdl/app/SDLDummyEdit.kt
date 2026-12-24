// Kotlin port of SDL 3.4.22's Android Java glue (zlib license).
package org.libsdl.app

import android.content.Context
import android.view.KeyEvent
import android.view.View
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection

/** A fake invisible editor view that receives text input and defines the pan & scan region. */
class SDLDummyEdit internal constructor(context: Context) : View(context), View.OnKeyListener {
    private var ic: InputConnection? = null
    internal var inputType = 0

    init {
        isFocusableInTouchMode = true
        isFocusable = true
        setOnKeyListener(this)
    }

    override fun onCheckIsTextEditor(): Boolean = true

    override fun onKey(v: View, keyCode: Int, event: KeyEvent): Boolean = SDLActivity.handleKeyEvent(v, keyCode, event, ic)

    override fun onKeyPreIme(keyCode: Int, event: KeyEvent): Boolean {
        // Not a complete keyboard-hidden detection (SDL bug 1639), but Back while editing closes it.
        if (event.action == KeyEvent.ACTION_UP && keyCode == KeyEvent.KEYCODE_BACK &&
            SDLActivity.mTextEdit?.visibility == VISIBLE
        ) {
            SDLActivity.onNativeKeyboardFocusLost()
        }
        return super.onKeyPreIme(keyCode, event)
    }

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection {
        val connection = SDLInputConnection(this, true)
        ic = connection
        outAttrs.inputType = inputType
        outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_FLAG_NO_FULLSCREEN
        return connection
    }
}
