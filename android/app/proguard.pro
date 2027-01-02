# JNA and the bindings find each other by name
-keep class com.sun.jna.** { *; }
-keep class app.clos.core.** { *; }
-dontwarn java.awt.**
