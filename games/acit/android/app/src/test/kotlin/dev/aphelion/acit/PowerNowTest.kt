package dev.aphelion.acit

import org.junit.Assert.assertEquals
import org.junit.Test

class PowerNowTest {
    @Test fun whatThePhoneGives() =
        assertEquals("temp=385 mv=4012 percent=71 plugged=0 current=-1530000", PowerNow.text(385, 4012, 71, 0, -1530000))

    @Test fun whatItDoesNotGiveIsLeftOut() {
        assertEquals("percent=50", PowerNow.text(null, null, 50, null, Int.MIN_VALUE.toLong()))
        assertEquals("", PowerNow.text(null, 0, null, null, Long.MIN_VALUE))
    }

    @Test fun voltsAndMicrovoltsReadAsMillivolts() {
        assertEquals("mv=4000", PowerNow.text(null, 4, null, null, null))
        assertEquals("mv=4012", PowerNow.text(null, 4012000, null, null, null))
    }
}
