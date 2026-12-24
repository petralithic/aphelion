// Kotlin port of SDL 3.4.22's Android Java glue (zlib license).
@file:Suppress("DEPRECATION") // Intent.getParcelableExtra(String): the typed overload is API 33.
// MissingPermission: Bluetooth calls run only after initializeBluetooth found BLUETOOTH_CONNECT granted.
@file:SuppressLint("MissingPermission")

package org.libsdl.app

import android.Manifest
import android.annotation.SuppressLint
import android.app.PendingIntent
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.SharedPreferences
import android.content.pm.PackageManager
import android.hardware.usb.UsbConstants
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbInterface
import android.hardware.usb.UsbManager
import android.os.Build
import android.util.Log

/**
 * hidapi's Android backend: USB HID interfaces and Bluetooth LE Steam Controllers.
 *
 * hid.cpp registers the instance natives on this class and calls initialize, openDevice,
 * writeReport, readReport and closeDevice by name and signature, so those keep their names,
 * parameter types and return types.
 */
class HIDDeviceManager private constructor(private val mContext: Context) {
    init {
        HIDDeviceRegisterCallback()
    }

    private val mDevicesById = HashMap<Int, HIDDevice>()
    private val mBluetoothDevices = HashMap<BluetoothDevice, HIDDeviceBLESteamController>()
    private val mSharedPreferences: SharedPreferences = mContext.getSharedPreferences("hidapi", Context.MODE_PRIVATE)
    private var mNextDeviceId = mSharedPreferences.getInt("next_device_id", 0)
    private var mUsbManager: UsbManager? = null

    private val mUsbBroadcast = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            val usbDevice = intent.getParcelableExtra<UsbDevice>(UsbManager.EXTRA_DEVICE) ?: return
            when (intent.action) {
                UsbManager.ACTION_USB_DEVICE_ATTACHED -> handleUsbDeviceAttached(usbDevice)
                UsbManager.ACTION_USB_DEVICE_DETACHED -> handleUsbDeviceDetached(usbDevice)
                ACTION_USB_PERMISSION ->
                    handleUsbDevicePermission(usbDevice, intent.getBooleanExtra(UsbManager.EXTRA_PERMISSION_GRANTED, false))
            }
        }
    }

    private val mBluetoothBroadcast = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            val device = intent.getParcelableExtra<BluetoothDevice>(BluetoothDevice.EXTRA_DEVICE)
            when (intent.action) {
                // A connected Steam Controller is set up.
                BluetoothDevice.ACTION_ACL_CONNECTED -> {
                    Log.d(TAG, "Bluetooth device connected: $device")
                    if (device != null && isSteamController(device)) connectBluetoothDevice(device)
                }
                // A disconnected device leaves the controller manager (if it was in it).
                BluetoothDevice.ACTION_ACL_DISCONNECTED -> {
                    Log.d(TAG, "Bluetooth device disconnected: $device")
                    if (device != null) disconnectBluetoothDevice(device)
                }
            }
        }
    }

    internal fun getContext(): Context = mContext

    internal fun getDeviceIDForIdentifier(identifier: String): Int {
        val editor = mSharedPreferences.edit()
        var result = mSharedPreferences.getInt(identifier, 0)
        if (result == 0) {
            result = mNextDeviceId++
            editor.putInt("next_device_id", mNextDeviceId)
        }
        editor.putInt(identifier, result)
        editor.apply()
        return result
    }

    private fun initializeUSB() {
        val usbManager = mContext.getSystemService(Context.USB_SERVICE) as? UsbManager ?: return
        mUsbManager = usbManager

        // USB broadcasts and permission completions.
        val filter = IntentFilter().apply {
            addAction(UsbManager.ACTION_USB_DEVICE_ATTACHED)
            addAction(UsbManager.ACTION_USB_DEVICE_DETACHED)
            addAction(ACTION_USB_PERMISSION)
        }
        registerExported(mUsbBroadcast, filter)

        for (usbDevice in usbManager.deviceList.values) handleUsbDeviceAttached(usbDevice)
    }

    internal fun getUSBManager(): UsbManager? = mUsbManager

    private fun registerExported(receiver: BroadcastReceiver, filter: IntentFilter) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            mContext.registerReceiver(receiver, filter, Context.RECEIVER_EXPORTED)
        } else {
            mContext.registerReceiver(receiver, filter)
        }
    }

    private fun unregister(receiver: BroadcastReceiver) {
        try {
            mContext.unregisterReceiver(receiver)
        } catch (_: Exception) {
            // It may never have been registered.
        }
    }

    private fun isHIDDeviceInterface(usbDevice: UsbDevice, usbInterface: UsbInterface): Boolean =
        usbInterface.interfaceClass == UsbConstants.USB_CLASS_HID ||
            isXbox360Controller(usbDevice, usbInterface) ||
            isXboxOneController(usbDevice, usbInterface)

    private fun isXbox360Controller(usbDevice: UsbDevice, usbInterface: UsbInterface): Boolean =
        usbInterface.interfaceClass == UsbConstants.USB_CLASS_VENDOR_SPEC &&
            usbInterface.interfaceSubclass == XB360_IFACE_SUBCLASS &&
            (usbInterface.interfaceProtocol == XB360_IFACE_PROTOCOL || usbInterface.interfaceProtocol == XB360W_IFACE_PROTOCOL) &&
            usbDevice.vendorId in XB360_VENDORS

    private fun isXboxOneController(usbDevice: UsbDevice, usbInterface: UsbInterface): Boolean =
        usbInterface.id == 0 &&
            usbInterface.interfaceClass == UsbConstants.USB_CLASS_VENDOR_SPEC &&
            usbInterface.interfaceSubclass == XB1_IFACE_SUBCLASS &&
            usbInterface.interfaceProtocol == XB1_IFACE_PROTOCOL &&
            usbDevice.vendorId in XB1_VENDORS

    private fun handleUsbDeviceAttached(usbDevice: UsbDevice) {
        connectHIDDeviceUSB(usbDevice)
    }

    private fun handleUsbDeviceDetached(usbDevice: UsbDevice) {
        // Upstream walks the map without its lock here and below: a device added on another thread meanwhile throws.
        val gone = synchronized(this) {
            mDevicesById.values.filter { usbDevice == it.device }.onEach { mDevicesById.remove(it.id) }
        }
        for (device in gone) {
            device.shutdown()
            HIDDeviceDisconnected(device.id)
        }
    }

    private fun handleUsbDevicePermission(usbDevice: UsbDevice, permissionGranted: Boolean) {
        val asked = synchronized(this) { mDevicesById.values.filter { usbDevice == it.device } }
        for (device in asked) HIDDeviceOpenResult(device.id, permissionGranted && device.open())
    }

    private fun connectHIDDeviceUSB(usbDevice: UsbDevice) {
        synchronized(this) {
            // Plugged in while the devices there are listed: it is in the list and announced as well.
            if (mDevicesById.values.any { usbDevice == it.device }) return
            var interfaceMask = 0
            for (interfaceIndex in 0 until usbDevice.interfaceCount) {
                val usbInterface = usbDevice.getInterface(interfaceIndex)
                if (!isHIDDeviceInterface(usbDevice, usbInterface)) continue
                // The Xbox Series X controller has a duplicate, inactive interface 0: add each interface once.
                val interfaceId = usbInterface.id
                if ((interfaceMask and (1 shl interfaceId)) != 0) continue
                interfaceMask = interfaceMask or (1 shl interfaceId)

                val device = HIDDeviceUSB(this, usbDevice, interfaceIndex)
                val id = device.id
                mDevicesById[id] = device
                HIDDeviceConnected(
                    id, device.identifier, device.vendorId, device.productId, device.serialNumber, device.version,
                    device.manufacturerName, device.productName, usbInterface.id, usbInterface.interfaceClass,
                    usbInterface.interfaceSubclass, usbInterface.interfaceProtocol, false, 0,
                )
            }
        }
    }

    private fun initializeBluetooth() {
        Log.d(TAG, "Initializing Bluetooth")
        val packageManager = mContext.packageManager

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S &&
            packageManager.checkPermission(Manifest.permission.BLUETOOTH_CONNECT, mContext.packageName) != PackageManager.PERMISSION_GRANTED
        ) {
            Log.d(TAG, "Couldn't initialize Bluetooth, missing android.permission.BLUETOOTH_CONNECT")
            return
        }
        if (Build.VERSION.SDK_INT <= Build.VERSION_CODES.R &&
            packageManager.checkPermission(Manifest.permission.BLUETOOTH, mContext.packageName) != PackageManager.PERMISSION_GRANTED
        ) {
            Log.d(TAG, "Couldn't initialize Bluetooth, missing android.permission.BLUETOOTH")
            return
        }
        if (!packageManager.hasSystemFeature(PackageManager.FEATURE_BLUETOOTH_LE)) {
            Log.d(TAG, "Couldn't initialize Bluetooth, this version of Android does not support Bluetooth LE")
            return
        }

        // No BluetoothManager: no Bluetooth support. No adapter: support in the codebase but no hardware.
        val bluetoothManager = mContext.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager ?: return
        val adapter = bluetoothManager.adapter ?: return

        // Bonded Steam Controllers.
        for (device in adapter.bondedDevices.orEmpty()) {
            Log.d(TAG, "Bluetooth device available: $device")
            if (isSteamController(device)) connectBluetoothDevice(device)
        }

        // These broadcasts don't arrive on Chromebooks.
        val filter = IntentFilter().apply {
            addAction(BluetoothDevice.ACTION_ACL_CONNECTED)
            addAction(BluetoothDevice.ACTION_ACL_DISCONNECTED)
        }
        registerExported(mBluetoothBroadcast, filter)
    }

    internal fun connectBluetoothDevice(bluetoothDevice: BluetoothDevice): Boolean {
        Log.v(TAG, "connectBluetoothDevice device=$bluetoothDevice")
        synchronized(this) {
            val existing = mBluetoothDevices[bluetoothDevice]
            if (existing != null) {
                Log.v(TAG, "Steam controller with address $bluetoothDevice already exists, attempting reconnect")
                existing.reconnect()
                return false
            }
            val device = HIDDeviceBLESteamController(this, bluetoothDevice)
            mBluetoothDevices[bluetoothDevice] = device
            mDevicesById[device.id] = device
            // The Steam Controller marks itself connected once its initialization is complete.
        }
        return true
    }

    internal fun disconnectBluetoothDevice(bluetoothDevice: BluetoothDevice) {
        synchronized(this) {
            val device = mBluetoothDevices.remove(bluetoothDevice) ?: return
            val id = device.id
            mDevicesById.remove(id)
            device.shutdown()
            HIDDeviceDisconnected(id)
        }
    }

    /** Whether [bluetoothDevice] is an original or second-generation Steam Controller. */
    internal fun isSteamController(bluetoothDevice: BluetoothDevice): Boolean {
        // Without a local name there is nothing to match.
        val name = bluetoothDevice.name ?: return false
        // Steam Controllers always support Bluetooth Low Energy.
        if ((bluetoothDevice.type and BluetoothDevice.DEVICE_TYPE_LE) == 0) return false
        return name == "SteamController" || name.startsWith("Steam Ctrl")
    }

    private fun close() {
        unregister(mUsbBroadcast)
        unregister(mBluetoothBroadcast)
        synchronized(this) {
            for (device in mDevicesById.values) device.shutdown()
            mDevicesById.clear()
            mBluetoothDevices.clear()
            HIDDeviceReleaseCallback()
        }
    }

    fun setFrozen(frozen: Boolean) {
        synchronized(this) {
            for (device in mDevicesById.values) device.setFrozen(frozen)
        }
    }

    private fun getDevice(id: Int): HIDDevice? = synchronized(this) {
        mDevicesById[id].also {
            if (it == null) {
                Log.v(TAG, "No device for id: $id")
                Log.v(TAG, "Available devices: ${mDevicesById.keys}")
            }
        }
    }

    // JNI interface: hid.cpp calls these by name and signature.

    fun initialize(usb: Boolean, bluetooth: Boolean): Boolean {
        Log.v(TAG, "initialize($usb, $bluetooth)")
        if (usb) initializeUSB()
        if (bluetooth) initializeBluetooth()
        return true
    }

    fun openDevice(deviceID: Int): Boolean {
        Log.v(TAG, "openDevice deviceID=$deviceID")
        val device = getDevice(deviceID)
        if (device == null) {
            HIDDeviceDisconnected(deviceID)
            return false
        }

        // A USB device needs permission first.
        val usbDevice = device.device
        val usbManager = mUsbManager
        if (usbDevice != null && usbManager != null && !usbManager.hasPermission(usbDevice)) {
            HIDDeviceOpenPending(deviceID)
            try {
                val flags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) PendingIntent.FLAG_MUTABLE else 0
                val intent = Intent(ACTION_USB_PERMISSION).setPackage(mContext.packageName)
                usbManager.requestPermission(usbDevice, PendingIntent.getBroadcast(mContext, 0, intent, flags))
            } catch (_: Exception) {
                Log.v(TAG, "Couldn't request permission for USB device $usbDevice")
                HIDDeviceOpenResult(deviceID, false)
            }
            return false
        }

        try {
            return device.open()
        } catch (e: Exception) {
            Log.e(TAG, "Got exception: " + Log.getStackTraceString(e))
        }
        return false
    }

    fun writeReport(deviceID: Int, report: ByteArray?, feature: Boolean): Int {
        try {
            val device = getDevice(deviceID)
            if (device == null) {
                HIDDeviceDisconnected(deviceID)
                return -1
            }
            return device.writeReport(report ?: return -1, feature)
        } catch (e: Exception) {
            Log.e(TAG, "Got exception: " + Log.getStackTraceString(e))
        }
        return -1
    }

    fun readReport(deviceID: Int, report: ByteArray?, feature: Boolean): Boolean {
        try {
            val device = getDevice(deviceID)
            if (device == null) {
                HIDDeviceDisconnected(deviceID)
                return false
            }
            return device.readReport(report ?: return false, feature)
        } catch (e: Exception) {
            Log.e(TAG, "Got exception: " + Log.getStackTraceString(e))
        }
        return false
    }

    fun closeDevice(deviceID: Int) {
        try {
            Log.v(TAG, "closeDevice deviceID=$deviceID")
            val device = getDevice(deviceID)
            if (device == null) {
                HIDDeviceDisconnected(deviceID)
                return
            }
            device.close()
        } catch (e: Exception) {
            Log.e(TAG, "Got exception: " + Log.getStackTraceString(e))
        }
    }

    // Natives, registered by hid.cpp (HIDDeviceManager_tab).

    private external fun HIDDeviceRegisterCallback()

    private external fun HIDDeviceReleaseCallback()

    external fun HIDDeviceConnected(
        deviceID: Int,
        identifier: String,
        vendorId: Int,
        productId: Int,
        serialNumber: String,
        releaseNumber: Int,
        manufacturerString: String,
        productString: String,
        interfaceNumber: Int,
        interfaceClass: Int,
        interfaceSubclass: Int,
        interfaceProtocol: Int,
        bBluetooth: Boolean,
        reportID: Int,
    )

    external fun HIDDeviceOpenPending(deviceID: Int)

    external fun HIDDeviceOpenResult(deviceID: Int, opened: Boolean)

    external fun HIDDeviceDisconnected(deviceID: Int)

    external fun HIDDeviceInputReport(deviceID: Int, report: ByteArray)

    external fun HIDDeviceReportResponse(deviceID: Int, report: ByteArray)

    companion object {
        private const val TAG = "hidapi"
        private const val ACTION_USB_PERMISSION = "org.libsdl.app.USB_PERMISSION"

        private const val XB360_IFACE_SUBCLASS = 93
        private const val XB360_IFACE_PROTOCOL = 1 // wired
        private const val XB360W_IFACE_PROTOCOL = 129 // wireless
        private val XB360_VENDORS = intArrayOf(
            0x0079, // GPD Win 2
            0x0351, // CRKD
            0x044f, // Thrustmaster
            0x045e, // Microsoft
            0x046d, // Logitech
            0x056e, // Elecom
            0x06a3, // Saitek
            0x0738, // Mad Catz
            0x07ff, // Mad Catz
            0x0e6f, // PDP
            0x0f0d, // Hori
            0x1038, // SteelSeries
            0x10f5, // Turtle Beach
            0x11c9, // Nacon
            0x1209, // Generic
            0x12ab, // Unknown
            0x1430, // RedOctane
            0x146b, // BigBen
            0x1532, // Razer Sabertooth
            0x15e4, // Numark
            0x162e, // Joytech
            0x1689, // Razer Onza
            0x1949, // Lab126, Inc.
            0x1bad, // Harmonix
            0x20d6, // PowerA
            0x24c6, // PowerA
            0x2c22, // Qanba
            0x2dc8, // 8BitDo
            0x3537, // GameSir
            0x3651, // CRKD
            0x37d7, // Flydigi
            0x3958, // Red Octane Games
            0x9886, // ASTRO Gaming
        )

        private const val XB1_IFACE_SUBCLASS = 71
        private const val XB1_IFACE_PROTOCOL = 208
        private val XB1_VENDORS = intArrayOf(
            0x0351, // CRKD
            0x03f0, // HP
            0x044f, // Thrustmaster
            0x045e, // Microsoft
            0x0738, // Mad Catz
            0x0b05, // ASUS
            0x0e6f, // PDP
            0x0f0d, // Hori
            0x10f5, // Turtle Beach
            0x1209, // Generic
            0x1532, // Razer Wildcat
            0x20d6, // PowerA
            0x24c6, // PowerA
            0x294b, // Snakebyte
            0x2dc8, // 8BitDo
            0x2e24, // Hyperkin
            0x2e95, // SCUF
            0x3285, // Nacon
            0x3537, // GameSir
            0x3651, // CRKD
            0x366c, // ByoWave
            0x3958, // Red Octane Games
        )

        private var sManager: HIDDeviceManager? = null
        private var sManagerRefCount = 0

        @JvmStatic
        fun acquire(context: Context): HIDDeviceManager {
            val manager = if (sManagerRefCount == 0) HIDDeviceManager(context).also { sManager = it } else sManager!!
            ++sManagerRefCount
            return manager
        }

        @JvmStatic
        fun release(manager: HIDDeviceManager) {
            if (manager !== sManager) return
            if (--sManagerRefCount == 0) {
                manager.close()
                sManager = null
            }
        }
    }
}
