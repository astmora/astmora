package ai.astmora.workbench

internal const val OTHER_PREFIX_KEY = "__other__"

internal data class ModelPrefixInfo(
    val key: String,
    val label: String,
    val shortLabel: String,
    val fromSlash: Boolean,
)

internal data class ModelPrefixEntry<T>(
    val item: T,
    val id: String,
    val fullLabel: String,
    val displayLabel: String,
)

internal data class ModelPrefixGroup<T>(
    val key: String,
    val label: String,
    val entries: List<ModelPrefixEntry<T>>,
)

private val CANONICAL_PREFIX_LABELS = mapOf(
    "claude" to "Claude",
    "gemini" to "Gemini",
    "glm" to "GLM",
    "gpt" to "GPT",
    "grok" to "Grok",
    "minimax" to "MiniMax",
    "deepseek" to "DeepSeek",
    "qwen" to "Qwen",
    "kimi" to "Kimi",
    "doubao" to "Doubao",
    "mistral" to "Mistral",
    "llama" to "Llama",
    "command" to "Command",
    "o1" to "O1",
    "o3" to "O3",
    "o4" to "O4",
)

private val PREFIX_SEPARATORS = charArrayOf('-', '_', ':', '.', ' ', '\t')

internal fun extractModelPrefix(id: String, displayLabel: String = id): ModelPrefixInfo {
    val full = displayLabel.trim().ifEmpty { id.trim() }
    val slashIdx = full.indexOf('/')
    if (slashIdx > 0 && slashIdx < full.length - 1) {
        val rawPrefix = full.substring(0, slashIdx).trim()
        val rest = full.substring(slashIdx + 1).trim()
        if (rawPrefix.isNotEmpty()) {
            val key = rawPrefix.lowercase()
            return ModelPrefixInfo(
                key = key,
                label = CANONICAL_PREFIX_LABELS[key] ?: rawPrefix,
                shortLabel = rest.ifEmpty { full },
                fromSlash = true,
            )
        }
    }

    val idSlashIdx = id.indexOf('/')
    if (idSlashIdx > 0 && idSlashIdx < id.length - 1) {
        val rawPrefix = id.substring(0, idSlashIdx).trim()
        val rest = id.substring(idSlashIdx + 1).trim()
        if (rawPrefix.isNotEmpty()) {
            val key = rawPrefix.lowercase()
            return ModelPrefixInfo(
                key = key,
                label = CANONICAL_PREFIX_LABELS[key] ?: rawPrefix,
                shortLabel = rest.ifEmpty { full },
                fromSlash = true,
            )
        }
    }

    val target = id.trim().ifEmpty { full }
    val sepIdx = target.indexOfAny(PREFIX_SEPARATORS)
    val rawToken = (if (sepIdx > 0) target.substring(0, sepIdx) else target).trim()
    if (rawToken.isEmpty()) {
        return ModelPrefixInfo(
            key = OTHER_PREFIX_KEY,
            label = "其他",
            shortLabel = full,
            fromSlash = false,
        )
    }
    val key = rawToken.lowercase()
    return ModelPrefixInfo(
        key = key,
        label = CANONICAL_PREFIX_LABELS[key] ?: rawToken,
        shortLabel = full,
        fromSlash = false,
    )
}

internal fun <T> groupModelsByPrefix(
    items: List<T>,
    getId: (T) -> String,
    getLabel: (T) -> String = getId,
): List<ModelPrefixGroup<T>> {
    if (items.isEmpty()) return emptyList()

    data class Bucket(
        val key: String,
        val label: String,
        var fromSlash: Boolean,
        val entries: MutableList<ModelPrefixEntry<T>>,
    )

    val buckets = LinkedHashMap<String, Bucket>()
    for (item in items) {
        val id = getId(item)
        val fullLabel = getLabel(item)
        val info = extractModelPrefix(id, fullLabel)
        val entry = ModelPrefixEntry(
            item = item,
            id = id,
            fullLabel = fullLabel,
            displayLabel = if (info.fromSlash) info.shortLabel else fullLabel,
        )
        val existing = buckets[info.key]
        if (existing != null) {
            existing.entries.add(entry)
            if (info.fromSlash) existing.fromSlash = true
        } else {
            buckets[info.key] = Bucket(
                key = info.key,
                label = info.label,
                fromSlash = info.fromSlash,
                entries = mutableListOf(entry),
            )
        }
    }

    val bucketList = buckets.values.toList()
    val shouldFoldSingletons = bucketList.size > 6
    val miscSingletons = if (shouldFoldSingletons) {
        bucketList.filter { b ->
            b.key != OTHER_PREFIX_KEY &&
                b.entries.size == 1 &&
                !b.fromSlash &&
                !CANONICAL_PREFIX_LABELS.containsKey(b.key)
        }
    } else {
        emptyList()
    }
    val foldKeys = if (miscSingletons.size >= 2) {
        miscSingletons.mapTo(HashSet()) { it.key }
    } else {
        emptySet()
    }

    val finalGroups = mutableListOf<ModelPrefixGroup<T>>()
    val otherEntries = mutableListOf<ModelPrefixEntry<T>>()

    for (bucket in bucketList) {
        if (bucket.key == OTHER_PREFIX_KEY || foldKeys.contains(bucket.key)) {
            otherEntries.addAll(
                bucket.entries.map { it.copy(displayLabel = it.fullLabel) },
            )
        } else {
            finalGroups.add(
                ModelPrefixGroup(
                    key = bucket.key,
                    label = bucket.label,
                    entries = bucket.entries.toList(),
                ),
            )
        }
    }

    finalGroups.sortWith(
        compareBy<ModelPrefixGroup<T>>(
            { group ->
                val first = group.label.firstOrNull()
                if (first != null && (first in 'A'..'Z' || first in 'a'..'z' || first in '0'..'9')) 0 else 1
            },
            { it.label.lowercase() },
        ),
    )

    if (otherEntries.isNotEmpty()) {
        otherEntries.sortBy { it.fullLabel.lowercase() }
        finalGroups.add(
            ModelPrefixGroup(
                key = OTHER_PREFIX_KEY,
                label = "其他",
                entries = otherEntries.toList(),
            ),
        )
    }

    return finalGroups
}
