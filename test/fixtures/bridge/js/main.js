import {Iterator, new as create, retain, release, toBytes} from 'tarantool:tarantool/box-tuple@0.3.0'
import {fromJson, toJson} from 'tarantool:tarantool/msgpack@0.3.0'
import {spaceByName} from 'tarantool:tarantool/database@0.3.0'

export function tSpaceByName(name) {
    return spaceByName(name)
}

export function tNew(data) {
    return create(data)
}

export function tRetain(t) {
    retain(t)
}

export function tRelease(t) {
    release(t)
}

export function tToBytes(t) {
    return toBytes(t)
}

function decoded(value) {
    return JSON.parse(toJson(value))
}

export function tIterTestAll(tuple) {
    const iterator = Iterator.new(tuple)
    const result = []
    try {
        while (true) {
            const position = iterator.position()
            const value = iterator.next()
            if (value === undefined) {
                break
            }
            result.push([position, decoded(value)])
        }

        iterator.rewind()
        const rewindPosition = iterator.position()
        const rewindValue = iterator.next()
        result.push(['rewind', rewindPosition, decoded(rewindValue)])

        const seekValue = iterator.seek(1)
        result.push(['seek', iterator.position(), decoded(seekValue)])
    } finally {
        iterator[Symbol.dispose]()
    }
    return fromJson(JSON.stringify(result))
}
