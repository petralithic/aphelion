package dev.aphelion.acit

import android.view.View
import android.view.ViewGroup
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Choosing saves to delete: what is chosen, what the question names, and that No is what a press gives. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class)
class DeleteSavesTest {
    private val all = listOf(
        SaveSync.Save("BCUS98124_SAVE_2", "Axiom City", 125, 3_000_000_000L, "c"),
        SaveSync.Save("BCUS98124_SAVE_0", "Zolar Forest", 65, 2_000_000_000L, "b"),
        SaveSync.Save("BCUS98124_SAVE_1", "", -1, 1_000_000_000L, "a"),
    )

    private fun texts(v: View): List<String> = when (v) {
        is android.widget.TextView -> listOf(v.text.toString())
        is ViewGroup -> (0 until v.childCount).flatMap { texts(v.getChildAt(it)) }
        else -> emptyList()
    }

    private fun items(v: View): List<Item> = when (v) {
        is Item -> listOf(v)
        is ViewGroup -> (0 until v.childCount).flatMap { items(v.getChildAt(it)) }
        else -> emptyList()
    }

    @Test fun theNewestStaysWhereverItIsInTheList() {
        assertEquals(setOf("BCUS98124_SAVE_0", "BCUS98124_SAVE_1"), allButTheNewest(all))
        assertEquals(setOf("BCUS98124_SAVE_0", "BCUS98124_SAVE_1"), allButTheNewest(all.reversed()))
        assertEquals(emptySet<String>(), allButTheNewest(all.take(1)))
        assertEquals(emptySet<String>(), allButTheNewest(emptyList()))
    }

    @Test fun aLineSaysWhatIsKnownOfTheSave() {
        assertTrue(saveLine(all[0]).startsWith("Slot 2, Axiom City, 2:05 played, "))
        assertFalse(saveLine(all[2]).contains("played"))
    }

    @Test fun severalAreChosenAndNamedBeforeTheyGo() {
        Robolectric.buildActivity(LauncherActivity::class.java).use { made ->
            val a = made.setup().get()
            a.showDeleteSaves(all)
            fun row(id: String) = items(a.root).first { it.testId == id }
            assertFalse("nothing chosen, nothing to delete", row("delete").isEnabled)
            assertTrue("a pad and a keyboard get to each save", all.all { row("save_" + it.slot).isFocusable })
            row("save_2").performClick()
            assertEquals("Delete", row("save_2").value)
            assertEquals("Keep", row("save_0").value)
            row("save_2").performClick()
            assertEquals("Keep", row("save_2").value)
            items(a.root).first { it.label == "All but the newest" }.performClick()
            assertEquals(listOf("Keep", "Delete", "Delete"), all.map { row("save_" + it.slot).value })
            row("delete").performClick()
            val said = texts(a.modal!!).joinToString("\n")
            assertTrue(said, said.contains("Delete these 2 saves?") && said.contains(saveLine(all[1])) && said.contains(saveLine(all[2])))
            assertFalse(said, said.contains("Axiom City"))
            assertEquals("Keep them", (a.modal!!.findFocus() as android.widget.TextView).text.toString())
        }
    }
}
