// Kotlin port of SDL 3.4.22's Android Java glue (zlib license).
package org.libsdl.app

import android.hardware.usb.UsbDevice

/** A HID device behind hidapi: a USB interface or a Bluetooth LE Steam Controller. */
internal interface HIDDevice {
    val id: Int
    val vendorId: Int
    val productId: Int
    val serialNumber: String
    val version: Int
    val manufacturerName: String
    val productName: String

    /** The USB device, or null for a Bluetooth one. */
    val device: UsbDevice?

    fun open(): Boolean

    fun writeReport(report: ByteArray, feature: Boolean): Int

    fun readReport(report: ByteArray, feature: Boolean): Boolean

    fun setFrozen(frozen: Boolean)

    fun close()

    fun shutdown()
}
