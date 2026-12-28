# JNA and the bindings find each other by name
-keep class com.sun.jna.** { *; }
-keep class app.hearth.core.** { *; }
-dontwarn java.awt.**
