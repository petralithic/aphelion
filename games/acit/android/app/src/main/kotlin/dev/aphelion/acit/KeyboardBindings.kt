package dev.aphelion.acit

/** The desktop builds' button names and SDL key-name format; unknown user keys are retained. */
internal object KeyboardBindings {
    val ALL: Array<Array<String>> = arrayOf(
        arrayOf("CROSS", "Cross: jump", "Space,Return"), arrayOf("CIRCLE", "Circle: back / action", "E,Backspace"),
        arrayOf("SQUARE", "Square: melee", "F"), arrayOf("TRIANGLE", "Triangle: quick select", "Q"),
        arrayOf("L1", "L1: strafe", "Mouse3"), arrayOf("R1", "R1: fire", "Mouse1"),
        arrayOf("L2", "L2", "Left Ctrl"), arrayOf("R2", "R2", "Right Shift"), arrayOf("L3", "L3: sprint", "Left Shift,V"),
        arrayOf("R3", "R3", "Mouse2,B"), arrayOf("START", "Start: pause", "Escape,P"), arrayOf("SELECT", "Select: map", "Tab,M"),
        arrayOf("UP", "D-pad up", "Up,1"), arrayOf("DOWN", "D-pad down", "Down,3"),
        arrayOf("LEFT", "D-pad left", "Left,4"), arrayOf("RIGHT", "D-pad right", "Right,2"),
        arrayOf("LS_UP", "Move forward", "W"), arrayOf("LS_DOWN", "Move backward", "S"),
        arrayOf("LS_LEFT", "Move left", "A"), arrayOf("LS_RIGHT", "Move right", "D"), arrayOf("WALK", "Walk (hold)", "Left Alt"),
        arrayOf("RS_UP", "Camera up", "I"), arrayOf("RS_DOWN", "Camera down", "K"),
        arrayOf("RS_LEFT", "Camera left", "J"), arrayOf("RS_RIGHT", "Camera right", "L"),
    )

    /** Null means restore the native default. The runtime remains the authority for supported SDL names. */
    fun normalize(input: String?): String? {
        if (input == null) return null
        if ('\n' in input || '\r' in input || '\u0000' in input) throw IllegalArgumentException("Use one line of key names.")
        if (input.isBlank()) return null
        val keys = input.split(',').map { it.trim() }.filter { it.isNotEmpty() }
        if (keys.size > 4) throw IllegalArgumentException("The game accepts at most four keys per button.")
        val out = keys.joinToString(",")
        if (out.toByteArray(Charsets.UTF_8).size > 240)
            throw IllegalArgumentException("This binding is too long for the native key parser.")
        return out.ifEmpty { null }
    }

    fun defaults(): Map<String, String?> = ALL.associateTo(LinkedHashMap()) { "APH_BIND_" + it[0] to null }
}
