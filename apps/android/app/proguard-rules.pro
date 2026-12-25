# Only native code calls these, which R8 can't see.
-keep, includedescriptorclasses class org.rustls.platformverifier.** { *; }
-keep class io.github.brpjerry.coversync.engine.** { *; }
-keep class com.sun.jna.** { *; }
-keep class * extends com.sun.jna.** { *; }
-keepattributes *Annotation*,InnerClasses,Signature
# JNA's desktop parts.
-dontwarn java.awt.**
