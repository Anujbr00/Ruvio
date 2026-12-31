package androidx.compose.runtime

// PROBE/PARITY SHIM (not app code): the @Composable annotation, so
// copied sources carrying @Composable compile under plain kotlinc
// (no Compose compiler plugin; the annotation is inert here).
@Retention(AnnotationRetention.BINARY)
@Target(
    AnnotationTarget.FUNCTION,
    AnnotationTarget.PROPERTY_GETTER,
    AnnotationTarget.CLASS,
    AnnotationTarget.TYPE,
    AnnotationTarget.CONSTRUCTOR,
)
annotation class Composable
