// Kotlin port of SDL 3.4.22's Android Java glue (zlib license).
// BluetoothGattCharacteristic.setValue, the byte[]-less write calls and the callbacks without a value: API 33 replaced them.
// MissingPermission: these objects exist only after HIDDeviceManager.initializeBluetooth found BLUETOOTH_CONNECT granted.
@file:Suppress("DEPRECATION", "OVERRIDE_DEPRECATION")
@file:SuppressLint("MissingPermission")

package org.libsdl.app

import android.annotation.SuppressLint
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCallback
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothGattDescriptor
import android.bluetooth.BluetoothGattService
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.content.Context
import android.hardware.usb.UsbDevice
import android.os.Handler
import android.os.Looper
import android.util.Log
import java.util.LinkedList
import java.util.UUID

/** A Steam Controller (original or second generation) over Bluetooth LE GATT. */
internal class HIDDeviceBLESteamController(manager: HIDDeviceManager, private val mDevice: BluetoothDevice) :
    BluetoothGattCallback(),
    HIDDevice {
    private var mManager: HIDDeviceManager? = manager
    private var mGatt: BluetoothGatt? = null
    private var mIsRegistered = false
    private var mIsConnected = false
    private val mIsChromebook = SDLActivity.isChromebook()
    private var mIsReconnecting = false
    private var mHasEnabledNotifications = false
    private var mHasSeenInputUpdate = false

    @Volatile private var mFrozen = false
    private val mOperations = LinkedList<GattOperation>()
    private var mCurrentOperation: GattOperation? = null
    private val mHandler = Handler(Looper.getMainLooper())
    private var mProductId = -1
    private var mReportId = 0
    private var mInputCharacteristic: UUID? = null
    private val mOutputReportChars = HashMap<Int, BluetoothGattCharacteristic>()

    val identifier: String = "SteamController.${mDevice.address}"

    override val id: Int = manager.getDeviceIDForIdentifier(identifier)

    init {
        mGatt = connectGatt()
    }

    /** One queued GATT request; runs on the main thread, then waits for its callback. */
    private class GattOperation(
        private val mGatt: BluetoothGatt?,
        private val mOp: Operation,
        private val mUuid: UUID,
        private val mValue: ByteArray? = null,
        val delayMs: Int = 0,
    ) {
        enum class Operation { CHR_READ, CHR_WRITE, ENABLE_NOTIFICATION }

        private var mResult = true

        fun run() {
            val gatt = mGatt ?: return
            val chr = getCharacteristic(gatt, mUuid)
            when (mOp) {
                Operation.CHR_READ -> {
                    mResult = chr != null && gatt.readCharacteristic(chr)
                    if (!mResult) Log.e(TAG, "Unable to read characteristic $mUuid")
                }
                Operation.CHR_WRITE -> {
                    mResult = chr != null && run {
                        chr.value = mValue
                        gatt.writeCharacteristic(chr)
                    }
                    if (!mResult) Log.e(TAG, "Unable to write characteristic $mUuid")
                }
                Operation.ENABLE_NOTIFICATION -> {
                    val cccd = chr?.getDescriptor(CLIENT_CHARACTERISTIC_CONFIG) ?: return
                    val properties = chr.properties
                    val value = when {
                        (properties and BluetoothGattCharacteristic.PROPERTY_NOTIFY) != 0 -> BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE
                        (properties and BluetoothGattCharacteristic.PROPERTY_INDICATE) != 0 -> BluetoothGattDescriptor.ENABLE_INDICATION_VALUE
                        else -> {
                            Log.e(TAG, "Unable to start notifications on input characteristic")
                            mResult = false
                            return
                        }
                    }
                    gatt.setCharacteristicNotification(chr, true)
                    cccd.value = value
                    mResult = gatt.writeDescriptor(cccd)
                    if (!mResult) Log.e(TAG, "Unable to write descriptor $mUuid")
                }
            }
        }

        fun finish(): Boolean = mResult

        private fun getCharacteristic(gatt: BluetoothGatt, uuid: UUID): BluetoothGattCharacteristic? =
            gatt.getService(STEAM_CONTROLLER_SERVICE)?.getCharacteristic(uuid)
    }

    // Chromebooks show this as a dual-mode device, and TRANSPORT_AUTO would pick BR/EDR: force LE.
    private fun connectGatt(): BluetoothGatt? {
        val context = mManager?.getContext() ?: return null
        return try {
            mDevice.connectGatt(context, false, this, BluetoothDevice.TRANSPORT_LE)
        } catch (_: Exception) {
            mDevice.connectGatt(context, false, this)
        }
    }

    private fun getConnectionState(): Int {
        // Without a context or Bluetooth there is no connection information: assume disconnected.
        val context = mManager?.getContext() ?: return BluetoothProfile.STATE_DISCONNECTED
        val btManager = context.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
            ?: return BluetoothProfile.STATE_DISCONNECTED
        return btManager.getConnectionState(mDevice, BluetoothProfile.GATT)
    }

    fun reconnect() {
        if (getConnectionState() != BluetoothProfile.STATE_CONNECTED) {
            mGatt?.disconnect()
            mGatt = connectGatt()
        }
    }

    private fun forceReconnect() {
        mIsReconnecting = true
        mGatt?.disconnect()
        mGatt = connectGatt()
    }

    private fun probeService(): Boolean {
        if (mIsRegistered) return true
        if (!mIsConnected) return false
        val gatt = mGatt ?: return false

        Log.v(TAG, "probeService controller=$this")
        val service = gatt.services.firstOrNull { it.uuid == STEAM_CONTROLLER_SERVICE }
        if (service != null) {
            Log.v(TAG, "Found Valve steam controller service ${service.uuid}")
            for (chr in service.characteristics) classifyCharacteristic(chr)
            for (chr in service.characteristics) {
                // Start notifications.
                if (chr.uuid == mInputCharacteristic && chr.getDescriptor(CLIENT_CHARACTERISTIC_CONFIG) != null) enableNotification(chr.uuid)
            }
            return true
        }

        if (gatt.services.isEmpty() && mIsChromebook && !mIsReconnecting) {
            Log.e(TAG, "Chromebook: Discovered services were empty; this almost certainly means the BtGatt.ContextMap bug has bitten us.")
            mIsConnected = false
            forceReconnect()
        }
        return false
    }

    private fun classifyCharacteristic(chr: BluetoothGattCharacteristic) {
        when (chr.uuid) {
            INPUT_CHARACTERISTIC_TRITON_0X45 -> {
                Log.v(TAG, "Found Triton input characteristic 0x45")
                setInput(TRITON_BLE_PID, 0x45, chr.uuid)
            }
            INPUT_CHARACTERISTIC_TRITON_0X47 -> {
                Log.v(TAG, "Found Triton input characteristic 0x47")
                setInput(TRITON_BLE_PID, 0x47, chr.uuid)
            }
            INPUT_CHARACTERISTIC_D0G -> {
                Log.v(TAG, "Found D0G input characteristic")
                setInput(D0G_BLE2_PID, 0x03, chr.uuid)
            }
            else -> {
                val match = REPORT_PATTERN.find(chr.uuid.toString()) ?: return
                try {
                    val reportId = match.groupValues[1].toInt(16) - 0x35
                    if (reportId >= 0x80) {
                        // A Triton output report characteristic.
                        Log.v(TAG, "Found Triton output report 0x${reportId.toString(16)}")
                        mOutputReportChars[reportId] = chr
                    }
                } catch (nfe: NumberFormatException) {
                    Log.w(TAG, "Could not parse report characteristic ${chr.uuid}: $nfe")
                }
            }
        }
    }

    private fun setInput(productId: Int, reportId: Int, characteristic: UUID) {
        mProductId = productId
        mReportId = reportId
        mInputCharacteristic = characteristic
    }

    private fun finishCurrentGattOperation() {
        val op = synchronized(mOperations) { mCurrentOperation.also { mCurrentOperation = null } }
        // A failed operation goes back to the front of the queue.
        if (op != null && !op.finish()) synchronized(mOperations) { mOperations.addFirst(op) }
        executeNextGattOperation()
    }

    private fun executeNextGattOperation() {
        val op = synchronized(mOperations) {
            if (mCurrentOperation != null || mOperations.isEmpty()) return
            mOperations.removeFirst().also { mCurrentOperation = it }
        }
        val runnable = Runnable {
            synchronized(mOperations) {
                val current = mCurrentOperation
                if (current == null) {
                    Log.e(TAG, "Current operation null in executor?")
                    return@Runnable
                }
                // Runs on the main thread; the GATT callback finishes it.
                current.run()
            }
        }
        if (op.delayMs == 0) mHandler.post(runnable) else mHandler.postDelayed(runnable, op.delayMs.toLong())
    }

    private fun queueGattOperation(op: GattOperation) {
        synchronized(mOperations) { mOperations.add(op) }
        executeNextGattOperation()
    }

    private fun enableNotification(chrUuid: UUID) {
        // Amazon Fire TV devices silently drop a notification write made too soon after connecting, so wait 500 ms.
        queueGattOperation(GattOperation(mGatt, GattOperation.Operation.ENABLE_NOTIFICATION, chrUuid, delayMs = 500))

        // They can also time out on writeDescriptor silently: check once later and write again.
        // Harmless elsewhere.
        mHandler.postDelayed({
            if (mHasEnabledNotifications) return@postDelayed
            if (mHasSeenInputUpdate) {
                // Input reports arriving means notifications are on, callback or not.
                Log.w(TAG, "WriteDescriptor has never returned, but we've seen input reports. Moving on with controller initialization.")
                mHasEnabledNotifications = true
                enableValveMode()
                return@postDelayed
            }
            // One more try.
            queueGattOperation(GattOperation(mGatt, GattOperation.Operation.ENABLE_NOTIFICATION, chrUuid, delayMs = 500))
        }, 1000)
    }

    private fun writeCharacteristic(uuid: UUID, value: ByteArray) {
        queueGattOperation(GattOperation(mGatt, GattOperation.Operation.CHR_WRITE, uuid, value))
    }

    private fun readCharacteristic(uuid: UUID) {
        queueGattOperation(GattOperation(mGatt, GattOperation.Operation.CHR_READ, uuid))
    }

    // BluetoothGattCallback

    override fun onConnectionStateChange(g: BluetoothGatt, status: Int, newState: Int) {
        mIsReconnecting = false
        if (newState == BluetoothProfile.STATE_CONNECTED) {
            mIsConnected = true
            // Run directly, without a GattOperation.
            if (!mIsRegistered) {
                mHandler.post {
                    // Not after shutdown.
                    if (mManager != null) g.discoverServices()
                }
            }
        } else if (newState == BluetoothProfile.STATE_DISCONNECTED) {
            mIsConnected = false
        }
        // Disconnection is handled through the ACTION_ACL_DISCONNECTED intent.
    }

    override fun onServicesDiscovered(gatt: BluetoothGatt, status: Int) {
        if (status != BluetoothGatt.GATT_SUCCESS) return
        if (gatt.services.isEmpty()) {
            Log.v(TAG, "onServicesDiscovered returned zero services; something has gone horribly wrong down in Android's Bluetooth stack.")
            mIsReconnecting = true
            mIsConnected = false
            gatt.disconnect()
            mGatt = connectGatt()
            return
        }
        if (productId == TRITON_BLE_PID) {
            // Triton controllers need Data Length Extensions, which Android enables only with a large
            // MTU request. 517 is effectively "please enable DLE" on some Android builds: don't change it.
            mGatt?.requestMtu(517)
        }
        probeService()
    }

    override fun onCharacteristicRead(gatt: BluetoothGatt, characteristic: BluetoothGattCharacteristic, status: Int) {
        if (characteristic.uuid == REPORT_CHARACTERISTIC && !mFrozen) mManager?.HIDDeviceReportResponse(id, characteristic.value)
        finishCurrentGattOperation()
    }

    override fun onCharacteristicWrite(gatt: BluetoothGatt, characteristic: BluetoothGattCharacteristic, status: Int) {
        // Register the controller with the native side only once it is fully configured.
        if (characteristic.uuid == REPORT_CHARACTERISTIC && !mIsRegistered) {
            Log.v(TAG, "Registering Steam Controller with ID: $id")
            register()
        }
        finishCurrentGattOperation()
    }

    override fun onCharacteristicChanged(gatt: BluetoothGatt, characteristic: BluetoothGattCharacteristic) {
        if (characteristic.uuid == mInputCharacteristic && !mFrozen) {
            mHasSeenInputUpdate = true
            mManager?.HIDDeviceInputReport(id, characteristic.value)
        }
    }

    private fun register() {
        mManager?.HIDDeviceConnected(
            id, identifier, vendorId, productId, serialNumber, version, manufacturerName, productName,
            0, 0, 0, 0, true, mReportId,
        )
        mIsRegistered = true
    }

    private fun enableValveMode() {
        val gatt = mGatt ?: return
        val reportChr = gatt.getService(STEAM_CONTROLLER_SERVICE)?.getCharacteristic(REPORT_CHARACTERISTIC) ?: return
        if (productId == TRITON_BLE_PID) {
            // A Triton is ready as it is.
            Log.v(TAG, "Registering Triton Steam Controller with ID: $id")
            register()
        } else {
            // The original controller must be put into Valve mode.
            Log.v(TAG, "Writing report characteristic to enter valve mode")
            reportChr.value = ENTER_VALVE_MODE
            gatt.writeCharacteristic(reportChr)
        }
    }

    override fun onDescriptorWrite(gatt: BluetoothGatt, descriptor: BluetoothGattDescriptor, status: Int) {
        if (descriptor.characteristic.uuid == mInputCharacteristic) {
            mHasEnabledNotifications = true
            enableValveMode()
        }
        finishCurrentGattOperation()
    }

    // HIDDevice

    override val vendorId: Int get() = VALVE_USB_VID

    override val productId: Int
        get() {
            if (mProductId <= 0) {
                // Newer (Triton) controllers advertise as "Steam Ctrl", the original as "SteamController".
                mProductId = if (mDevice.name?.startsWith("Steam Ctrl") == true) TRITON_BLE_PID else D0G_BLE2_PID
            }
            return mProductId
        }

    // Steam reads the real one later through a feature report.
    override val serialNumber: String get() = "12345"

    override val version: Int get() = 0

    override val manufacturerName: String get() = "Valve Corporation"

    override val productName: String get() = "Steam Controller"

    override val device: UsbDevice? get() = null

    override fun open(): Boolean = true

    override fun writeReport(report: ByteArray, feature: Boolean): Int {
        if (!mIsRegistered) {
            Log.e(TAG, "Attempted writeReport before Steam Controller is registered!")
            if (mIsConnected) probeService()
            return -1
        }

        if (feature) {
            // The first byte doesn't go over the air.
            writeCharacteristic(REPORT_CHARACTERISTIC, report.copyOfRange(1, report.size - 1))
            return report.size
        }
        // An original Steam Controller takes output reports on the report characteristic.
        if (productId == D0G_BLE2_PID) {
            writeCharacteristic(REPORT_CHARACTERISTIC, report)
            return report.size
        }
        // A Triton has a characteristic per report.
        if (report.isNotEmpty()) {
            val reportId = report[0].toInt() and 0xFF
            val target = mOutputReportChars[reportId]
            if (target != null) {
                writeCharacteristic(target.uuid, report.copyOfRange(1, report.size - 1))
                return report.size
            }
            Log.w(TAG, "Got report write request for unknown report type 0x${reportId.toString(16)}")
        }
        return -1
    }

    override fun readReport(report: ByteArray, feature: Boolean): Boolean {
        if (!mIsRegistered) {
            Log.e(TAG, "Attempted readReport before Steam Controller is registered!")
            if (mIsConnected) probeService()
            return false
        }
        if (!feature) return false // not implemented
        readCharacteristic(REPORT_CHARACTERISTIC)
        return true
    }

    override fun close() {}

    override fun setFrozen(frozen: Boolean) {
        mFrozen = frozen
    }

    override fun shutdown() {
        close()
        mGatt?.let {
            it.disconnect()
            it.close()
        }
        mGatt = null
        mManager = null
        mIsRegistered = false
        mIsConnected = false
        synchronized(mOperations) { mOperations.clear() }
    }

    private companion object {
        const val TAG = "hidapi"
        const val VALVE_USB_VID = 0x28DE
        const val D0G_BLE2_PID = 0x1106
        const val TRITON_BLE_PID = 0x1303

        val STEAM_CONTROLLER_SERVICE: UUID = UUID.fromString("100F6C32-1735-4313-B402-38567131E5F3")
        val INPUT_CHARACTERISTIC_D0G: UUID = UUID.fromString("100F6C33-1735-4313-B402-38567131E5F3")
        val INPUT_CHARACTERISTIC_TRITON_0X45: UUID = UUID.fromString("100F6C7A-1735-4313-B402-38567131E5F3")
        val INPUT_CHARACTERISTIC_TRITON_0X47: UUID = UUID.fromString("100F6C7C-1735-4313-B402-38567131E5F3")
        val REPORT_CHARACTERISTIC: UUID = UUID.fromString("100F6C34-1735-4313-B402-38567131E5F3")
        val CLIENT_CHARACTERISTIC_CONFIG: UUID = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb")
        val ENTER_VALVE_MODE = byteArrayOf(0xC0.toByte(), 0x87.toByte(), 0x03, 0x08, 0x07, 0x00)
        val REPORT_PATTERN = Regex("100F6C([0-9A-Z]{2})", RegexOption.IGNORE_CASE)
    }
}
