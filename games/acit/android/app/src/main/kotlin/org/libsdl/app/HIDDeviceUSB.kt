// Kotlin port of SDL 3.4.22's Android Java glue (zlib license).
package org.libsdl.app

import android.hardware.usb.UsbConstants
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbDeviceConnection
import android.hardware.usb.UsbEndpoint
import android.util.Log
import java.util.Locale
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

/** One HID (or Xbox) interface of a USB device. */
internal class HIDDeviceUSB(manager: HIDDeviceManager, private val mDevice: UsbDevice, private val mInterfaceIndex: Int) : HIDDevice {
    private var mManager: HIDDeviceManager? = manager
    private val mInterface = mDevice.getInterface(mInterfaceIndex).id
    private var mConnection: UsbDeviceConnection? = null
    private var mInputEndpoint: UsbEndpoint? = null
    private var mOutputEndpoint: UsbEndpoint? = null
    private var mInputThread: InputThread? = null

    @Volatile private var mRunning = false

    @Volatile private var mFrozen = false
    private val mFrozenLock = ReentrantLock()
    private val mUnfrozen = mFrozenLock.newCondition()

    @Volatile private var mClaimed = false

    val identifier: String =
        String.format(Locale.ENGLISH, "%s/%x/%x/%d", mDevice.deviceName, mDevice.vendorId, mDevice.productId, mInterfaceIndex)

    override val id: Int = manager.getDeviceIDForIdentifier(identifier)

    override val vendorId: Int get() = mDevice.vendorId

    override val productId: Int get() = mDevice.productId

    override val serialNumber: String
        get() = try {
            mDevice.serialNumber
        } catch (_: Exception) {
            // App permissions may hide the serial number.
            null
        } ?: ""

    override val version: Int get() = 0

    override val manufacturerName: String get() = mDevice.manufacturerName ?: "%x".format(vendorId)

    override val productName: String get() = mDevice.productName ?: "%x".format(productId)

    override val device: UsbDevice get() = mDevice

    private val deviceName: String
        get() = "$manufacturerName $productName(0x${"%x".format(vendorId)}/0x${"%x".format(productId)})"

    override fun open(): Boolean {
        val connection = mManager?.getUSBManager()?.openDevice(mDevice)
        if (connection == null) {
            Log.w(TAG, "Unable to open USB device $deviceName")
            return false
        }
        mConnection = connection

        // Force claim our interface.
        val iface = mDevice.getInterface(mInterfaceIndex)
        if (!connection.claimInterface(iface, true)) {
            Log.w(TAG, "Failed to claim interfaces on USB device $deviceName")
            close()
            return false
        }
        mClaimed = true

        for (j in 0 until iface.endpointCount) {
            val endpoint = iface.getEndpoint(j)
            when (endpoint.direction) {
                UsbConstants.USB_DIR_IN -> if (mInputEndpoint == null) mInputEndpoint = endpoint
                UsbConstants.USB_DIR_OUT -> if (mOutputEndpoint == null) mOutputEndpoint = endpoint
            }
        }

        // Only an input endpoint is required: the original Steam Controller and its wireless dongle
        // have no output endpoint, and refusing them would fall back to Android's gamepad handling.
        if (mInputEndpoint == null) {
            Log.w(TAG, "Missing required endpoint on USB device $deviceName")
            connection.releaseInterface(iface)
            close()
            return false
        }

        mRunning = true
        mInputThread = InputThread().also { it.start() }
        return true
    }

    override fun writeReport(report: ByteArray, feature: Boolean): Int {
        val connection = mConnection
        if (connection == null) {
            Log.w(TAG, "writeReport() called with no device connection")
            return -1
        }
        if (!mClaimed) {
            Log.w(TAG, "writeReport() called but some other process currently owns the USB device")
            return -1
        }

        if (feature) {
            val reportNumber = report[0]
            // Report ID 0 doesn't go over the wire.
            val skippedReportId = reportNumber.toInt() == 0
            val offset = if (skippedReportId) 1 else 0
            val length = report.size - offset
            val res = connection.controlTransfer(
                UsbConstants.USB_TYPE_CLASS or RECIPIENT_INTERFACE or UsbConstants.USB_DIR_OUT,
                HID_SET_REPORT,
                (HID_FEATURE shl 8) or reportNumber.toInt(),
                mInterface,
                report,
                offset,
                length,
                TIMEOUT_MS,
            )
            if (res < 0) {
                Log.w(TAG, "writeFeatureReport() returned $res on device $deviceName")
                return -1
            }
            return if (skippedReportId) length + 1 else length
        }

        val output = mOutputEndpoint
        if (output == null) {
            Log.e(TAG, "Tried to write an output report to an interface with no output endpoint!")
            return -1
        }
        val res = connection.bulkTransfer(output, report, report.size, TIMEOUT_MS)
        if (res != report.size) Log.w(TAG, "writeOutputReport() returned $res on device $deviceName")
        return res
    }

    override fun readReport(report: ByteArray, feature: Boolean): Boolean {
        val reportNumber = report[0]
        val connection = mConnection
        if (connection == null) {
            Log.w(TAG, "readReport() called with no device connection")
            return false
        }
        if (!mClaimed) return !feature

        // Offset the buffer by 1 for report ID 0, so the ID stays in byte 0.
        val skippedReportId = reportNumber.toInt() == 0
        val offset = if (skippedReportId) 1 else 0
        var length = report.size - offset
        var res = connection.controlTransfer(
            UsbConstants.USB_TYPE_CLASS or RECIPIENT_INTERFACE or UsbConstants.USB_DIR_IN,
            HID_GET_REPORT,
            ((if (feature) HID_FEATURE else HID_INPUT) shl 8) or reportNumber.toInt(),
            mInterface,
            report,
            offset,
            length,
            TIMEOUT_MS,
        )
        if (res < 0) {
            Log.w(TAG, "getFeatureReport() returned $res on device $deviceName")
            return false
        }
        if (skippedReportId) {
            ++res
            ++length
        }
        val data = if (res == length) report else report.copyOfRange(0, res)
        mManager?.HIDDeviceReportResponse(id, data)
        return true
    }

    override fun close() {
        mRunning = false
        mInputThread?.let { thread ->
            while (thread.isAlive) {
                thread.interrupt()
                try {
                    thread.join()
                } catch (_: InterruptedException) {
                    // Keep trying until it's done.
                }
            }
        }
        mInputThread = null
        mConnection?.let { connection ->
            if (mClaimed) connection.releaseInterface(mDevice.getInterface(mInterfaceIndex))
            connection.close()
        }
        mConnection = null
        mClaimed = false
    }

    override fun shutdown() {
        close()
        mManager = null
    }

    override fun setFrozen(frozen: Boolean) {
        mFrozenLock.withLock {
            mFrozen = frozen
            mUnfrozen.signalAll()
        }
    }

    // Releases the interface while frozen so the system can use the device, and reclaims it
    // when unfrozen. Runs on the input thread so the UI thread never blocks on USB calls.
    private fun waitWhileFrozen(connection: UsbDeviceConnection) {
        val iface = mDevice.getInterface(mInterfaceIndex)
        if (mClaimed) {
            if (connection.releaseInterface(iface)) mClaimed = false else Log.e(TAG, "Tried to release claim on USB device, but failed!")
        }
        mFrozenLock.withLock {
            while (mRunning && mFrozen) {
                try {
                    mUnfrozen.await()
                } catch (_: InterruptedException) {
                    // close() interrupts this when it's time to stop.
                }
            }
        }
        if (mRunning && !mClaimed) {
            if (connection.claimInterface(iface, true)) mClaimed = true else Log.e(TAG, "Tried to regain claim on USB device, but failed!")
        }
    }

    private inner class InputThread : Thread() {
        override fun run() {
            val connection = mConnection ?: return
            val endpoint = mInputEndpoint ?: return
            val packetSize = endpoint.maxPacketSize
            val packet = ByteArray(packetSize)
            while (mRunning) {
                if (mFrozen) {
                    waitWhileFrozen(connection)
                    continue
                }
                val r = try {
                    connection.bulkTransfer(endpoint, packet, packetSize, TIMEOUT_MS)
                } catch (e: Exception) {
                    Log.v(TAG, "Exception in UsbDeviceConnection bulktransfer: $e")
                    break
                }
                // r < 0 is a timeout or an I/O error.
                if (r > 0 && !mFrozen) {
                    val data = if (r == packetSize) packet else packet.copyOfRange(0, r)
                    mManager?.HIDDeviceInputReport(this@HIDDeviceUSB.id, data)
                }
            }
        }
    }

    private companion object {
        const val TAG = "hidapi"
        const val RECIPIENT_INTERFACE = 0x01
        const val HID_GET_REPORT = 0x01
        const val HID_SET_REPORT = 0x09
        const val HID_INPUT = 1
        const val HID_FEATURE = 3
        const val TIMEOUT_MS = 1000
    }
}
