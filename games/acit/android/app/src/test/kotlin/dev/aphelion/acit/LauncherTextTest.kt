package dev.aphelion.acit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** What the launcher shows and tells screen readers, checked without a device. */
class LauncherTextTest {
    @Test fun sizesUnderAKilobyteAreBytesNotZeroKb() {
        assertEquals("85 bytes", Store.size(85))
        assertEquals("0 bytes", Store.size(0))
        assertEquals("1 KB", Store.size(1024))
        assertEquals("2 KB", Store.size(1025))   // rounded up
        assertEquals("250 MB", Store.size(250L shl 20))
        assertEquals("1.5 GB", Store.size(3L shl 29))
    }

    @Test fun buttonsAreNamedByWhatTheyDraw() {
        assertEquals("Import a .iso or .zip, Read-only source", Named.describe("Import a .iso or .zip", "Read-only source", null))
        assertEquals("Resolution, 2x", Named.describe("Resolution", "", "2x"))
        assertEquals("Back", Named.describe("Back", null, null))
    }

    @Test fun buttonTestIdsAreStableSlugs() {
        assertEquals("import_a_iso_or_zip", Named.id("Import a .iso or .zip"))
        assertEquals("add_update_1_20", Named.id("Add update 1.20"))
        assertEquals("button", Named.id("▶"))
    }

    @Test fun anImportOffersTheMissingPieceNext() {
        assertEquals(Store.NextStep.ADD_UPDATE, Store.nextStep(Store.updateMissing("no PARAM.SFO")))
        assertEquals(Store.NextStep.ADD_EBOOT, Store.nextStep(Store.EBOOT_MISSING))
        assertEquals(Store.NextStep.ADD_EBOOT, Store.nextStep(Store.ebootInvalid("not an ELF")))
        assertEquals(Store.NextStep.ADD_EBOOT, Store.nextStep(Store.EBOOT_NOT_120))
        assertEquals(Store.NextStep.ADD_EBOOT, Store.nextStep(Store.EBOOT_MISSING_DISC))
        assertEquals(Store.NextStep.ADD_EBOOT, Store.nextStep(Store.EBOOT_NOT_THE_DISCS))
        assertEquals(Store.NextStep.NONE, Store.nextStep("No game added yet."))
        assertEquals(Store.NextStep.NONE, Store.nextStep("ok"))
    }
}
