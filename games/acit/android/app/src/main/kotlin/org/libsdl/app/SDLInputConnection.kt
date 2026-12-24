// Kotlin port of SDL 3.4.22's Android Java glue (zlib license).
package org.libsdl.app

import android.text.Editable
import android.view.KeyEvent
import android.view.View
import android.view.inputmethod.BaseInputConnection
import android.widget.EditText
import kotlin.math.min

/** Turns IME edits into SDL text and key events. SDL_android.c registers this class's static natives. */
internal class SDLInputConnection(targetView: View, fullEditor: Boolean) : BaseInputConnection(targetView, fullEditor) {
    private val mEditText = EditText(targetView.context)
    private var mCommittedText = ""

    override fun getEditable(): Editable? = mEditText.editableText

    override fun sendKeyEvent(event: KeyEvent): Boolean {
        // Soft keyboards no longer send key presses (commitText generates them), but Return still
        // does: it hides the keyboard instead of pressing a button.
        if (event.keyCode == KeyEvent.KEYCODE_ENTER && SDLActivity.onNativeSoftReturnKey()) return true
        return super.sendKeyEvent(event)
    }

    override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean {
        if (!super.commitText(text, newCursorPosition)) return false
        updateText()
        return true
    }

    override fun setComposingText(text: CharSequence?, newCursorPosition: Int): Boolean {
        if (!super.setComposingText(text, newCursorPosition)) return false
        updateText()
        return true
    }

    override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
        // Backspace arrives as a deletion before the cursor (SDL bug 2265).
        if (beforeLength > 0 && afterLength == 0) {
            repeat(beforeLength) { nativeGenerateScancodeForUnichar('\b') }
            return true
        }
        if (!super.deleteSurroundingText(beforeLength, afterLength)) return false
        updateText()
        return true
    }

    private fun updateText() {
        val text = (editable ?: return).toString()
        val compareLength = min(text.length, mCommittedText.length)

        // Backspace over characters that are no longer in the string.
        var matchLength = 0
        while (matchLength < compareLength) {
            val codePoint = mCommittedText.codePointAt(matchLength)
            if (codePoint != text.codePointAt(matchLength)) break
            matchLength += Character.charCount(codePoint)
        }
        // FIXME (upstream): this doesn't handle graphemes.
        var offset = matchLength
        while (offset < mCommittedText.length) {
            val codePoint = mCommittedText.codePointAt(offset)
            nativeGenerateScancodeForUnichar('\b')
            offset += Character.charCount(codePoint)
        }

        if (matchLength < text.length) {
            val pendingText = text.substring(matchLength)
            if (!SDLActivity.dispatchingKeyEvent()) {
                offset = 0
                while (offset < pendingText.length) {
                    val codePoint = pendingText.codePointAt(offset)
                    if (codePoint == '\n'.code && SDLActivity.onNativeSoftReturnKey()) return
                    // Higher code points don't generate simulated scancodes.
                    if (codePoint in 1..127) nativeGenerateScancodeForUnichar(codePoint.toChar())
                    offset += Character.charCount(codePoint)
                }
            }
            nativeCommitText(pendingText, 0)
        }
        mCommittedText = text
    }

    companion object {
        @JvmStatic external fun nativeCommitText(text: String, newCursorPosition: Int)

        @JvmStatic external fun nativeGenerateScancodeForUnichar(c: Char)
    }
}
