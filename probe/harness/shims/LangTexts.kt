package org.jetbrains.compose.resources

// PARITY/PROBE SHIMS (not app code): id -> English text for the
// generated LangResources.kt ids (1000+), extracted from the real
// composeResources/values/strings.xml. Used by the getString /
// stringResource shims so copied PlayerLanguagePreferences code
// resolves labels exactly as the app does with default resources.
internal val LANG_TEXTS: Map<Int, String> = mapOf(
    1000 to "Afrikaans",
    1001 to "Albanian",
    1002 to "Amharic",
    1003 to "Arabic",
    1004 to "Armenian",
    1005 to "Azerbaijani",
    1006 to "Basque",
    1007 to "Belarusian",
    1008 to "Bengali",
    1009 to "Bosnian",
    1010 to "Bulgarian",
    1011 to "Burmese",
    1012 to "Catalan",
    1013 to "Chinese",
    1014 to "Chinese (Simplified)",
    1015 to "Chinese (Traditional)",
    1016 to "Croatian",
    1017 to "Czech",
    1018 to "Danish",
    1019 to "Dutch",
    1020 to "English",
    1021 to "Estonian",
    1022 to "Filipino",
    1023 to "Finnish",
    1024 to "French",
    1025 to "Galician",
    1026 to "Georgian",
    1027 to "German",
    1028 to "Greek",
    1029 to "Gujarati",
    1030 to "Hebrew",
    1031 to "Hindi",
    1032 to "Hungarian",
    1033 to "Icelandic",
    1034 to "Indonesian",
    1035 to "Irish",
    1036 to "Italian",
    1037 to "Japanese",
    1038 to "Kannada",
    1039 to "Kazakh",
    1040 to "Khmer",
    1041 to "Korean",
    1042 to "Lao",
    1043 to "Latvian",
    1044 to "Lithuanian",
    1045 to "Macedonian",
    1046 to "Malay",
    1047 to "Malayalam",
    1048 to "Maltese",
    1049 to "Marathi",
    1050 to "Mongolian",
    1051 to "Nepali",
    1052 to "Norwegian",
    1053 to "Persian",
    1054 to "Polish",
    1055 to "Portuguese (Brazil)",
    1056 to "Portuguese (Portugal)",
    1057 to "Punjabi",
    1058 to "Romanian",
    1059 to "Russian",
    1060 to "Serbian",
    1061 to "Sinhala",
    1062 to "Slovak",
    1063 to "Slovenian",
    1064 to "Spanish",
    1065 to "Spanish (Latin America)",
    1066 to "Swahili",
    1067 to "Swedish",
    1068 to "Tamil",
    1069 to "Telugu",
    1070 to "Thai",
    1071 to "Turkish",
    1072 to "Ukrainian",
    1073 to "Urdu",
    1074 to "Uzbek",
    1075 to "Vietnamese",
    1076 to "Welsh",
    1077 to "Zulu",
    1078 to "%1${'$'}s (%2${'$'}s)",
    1079 to "Default (media file)",
    1080 to "Device language",
    1081 to "Forced",
    1082 to "None",
    1083 to "Original language",
    1084 to "Unknown",
    2000 to "Unknown",
    2001 to "Season %1\$d - %2\$s",
    2002 to "Creator",
    2003 to "Director",
    2004 to "Writer",
)

/** Minimal %n$s substitution for shimmed format strings. */
internal fun formatProbeArgs(text: String, args: Array<out Any>): String {
    if (args.isEmpty()) return text
    var out = text
    for ((index, arg) in args.withIndex()) {
        out = out.replace("%" + (index + 1).toString() + '$' + "s", arg.toString())
        // Phase 4 step 4: trailer_season_label uses %1$d; probe
        // parsers never request %-formatted ids, so this is inert
        // for existing fixtures.
        out = out.replace("%" + (index + 1).toString() + '$' + "d", arg.toString())
    }
    return out
}
