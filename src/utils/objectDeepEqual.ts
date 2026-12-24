const { propertyIsEnumerable } = Object.prototype;

export function deepEqual(obj1: unknown, obj2: unknown) {
    if (obj1 === obj2) return true;
    if (typeof obj1 !== 'object' || typeof obj2 !== 'object' || obj1 == null || obj2 == null) {
        return false;
    }

    const keys1 = Object.keys(obj1);
    const keys2 = Object.keys(obj2);

    if (keys1.length !== keys2.length) return false;

    for (const key of keys1) {
        // Matches Object.keys: own and enumerable, so inherited keys and an array's length don't count.
        if (!propertyIsEnumerable.call(obj2, key) || !deepEqual(obj1[key], obj2[key])) return false;
    }

    return true;
}
