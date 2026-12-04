pragma ComponentBehavior: Bound
import QtQuick

Image {
    id: field
    required property bool moving
    property real phase: 0

    // Coordinates match the 1920×1080 final frame and the atlas's 56px cells.
    readonly property var centres: [
        [1726, 668], [1608, 548], [1708, 793], [274, 788], [503, 176], [590, 812],
        [852, 677], [1512, 480], [1175, 621], [1313, 544], [1491, 690], [1454, 535],
        [1646, 565], [1335, 438], [1398, 374], [1423, 559], [360, 872], [1316, 591],
        [1460, 467], [1469, 581], [1677, 482], [1440, 429], [1272, 318], [1569, 603],
        [1547, 506], [773, 665], [1443, 701], [1503, 248], [1398, 463], [1809, 574],
        [1645, 614], [258, 143], [1620, 489], [1431, 597], [767, 544], [1629, 435],
        [1510, 440], [1142, 708], [1666, 536], [1417, 634], [1479, 629], [1404, 507],
        [292, 748], [1899, 568], [1260, 645], [1670, 585], [377, 768], [510, 778],
        [1767, 330], [1718, 525], [1313, 747], [812, 693], [792, 807], [1566, 693],
        [1831, 421], [1605, 716], [1474, 861], [1741, 414], [1559, 551], [1512, 574],
        [1271, 703], [488, 863], [255, 883], [430, 713], [1903, 679], [1554, 452],
        [1707, 579], [1487, 383], [1314, 492], [763, 710], [760, 835], [1231, 671]
    ]
    readonly property real scaleX: width / 1920
    readonly property real scaleY: height / 1080

    source: "boot-particles-final.png"
    fillMode: Image.Stretch

    NumberAnimation on phase {
        running: field.moving
        from: 0
        to: 2 * Math.PI
        duration: 18000
        loops: Animation.Infinite
    }

    Repeater {
        model: field.centres

        Image {
            required property int index
            required property var modelData
            readonly property real offset: index * 2.399963
            readonly property real frequency: 1 + index % 3
            readonly property real depth: 1 / (1 + index * 0.014)
            readonly property real wave: field.phase * frequency
            readonly property real driftX: Math.sin(wave + offset) - Math.sin(offset)
            readonly property real driftY: Math.cos(wave + offset * 2) - Math.cos(offset * 2)

            source: "login-particle-atlas.png"
            sourceClipRect: Qt.rect((index % 8) * 56, Math.floor(index / 8) * 56, 56, 56)
            width: 56 * field.scaleX
            height: 56 * field.scaleY
            x: (modelData[0] - 28 + 34 * depth * driftX) * field.scaleX
            y: (modelData[1] - 28 + 14 * depth * driftY) * field.scaleY
            opacity: 1 - 0.13 * Math.abs(driftY)
        }
    }
}
