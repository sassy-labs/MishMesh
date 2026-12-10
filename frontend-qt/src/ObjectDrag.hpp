#pragma once

#include "DocumentController.hpp"

#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMimeData>
#include <QFile>
#include <QFileInfo>
#include <QUrl>
#include <QUuid>

#include <functional>
#include <optional>

// Objects of a document dragged between panels, windows and apps (ADR-0020, ADR-0026): an asset
// onto a property that references its kind, into a viewport, onto a node. The drag names the
// object by its table and packed row in the document it came from, and carries a package (a small
// glTF binary with the object and what it needs) so another document, in this app or another, can
// copy it in when it's dropped there.
namespace objectdrag {

inline const QString MimeType = QStringLiteral("application/x-mishmesh-object");

struct Dragged {
    QString table;
    // In the document it came from.
    quint64 row = 0;
    QString document;
    QByteArray package;
};

inline QMimeData* encode(const DocumentController& controller, const QString& table, quint64 row)
{
    auto* data = new QMimeData;
    QJsonObject object{{"table", table}, {"row", QString::number(row)}, {"document", controller.documentId()}};
    const rust::Vec<uint8_t> package = mishmesh::package_object(controller.document(), mishmesh::utf8(table), row);
    if (!package.empty())
        object[QStringLiteral("package")] =
            QString::fromLatin1(QByteArray(reinterpret_cast<const char*>(package.data()), qsizetype(package.size())).toBase64());
    data->setData(MimeType, QJsonDocument(object).toJson(QJsonDocument::Compact));
    return data;
}

inline std::optional<Dragged> decode(const QMimeData* data)
{
    if (!data || !data->hasFormat(MimeType))
        return std::nullopt;
    const QJsonObject object = QJsonDocument::fromJson(data->data(MimeType)).object();
    return Dragged{object[QStringLiteral("table")].toString(), object[QStringLiteral("row")].toString().toULongLong(),
                   object[QStringLiteral("document")].toString(),
                   QByteArray::fromBase64(object[QStringLiteral("package")].toString().toLatin1())};
}

// Whether the drag can land in this document: its own object, or a package to copy in.
inline bool usable(const DocumentController& controller, const Dragged& dragged)
{
    return dragged.document == controller.documentId() || !dragged.package.isEmpty();
}

// Copies the object a package holds into the document (`object.receive`), as part of the
// current interaction; returns the copy's row.
inline std::optional<quint64> receive(DocumentController& controller, const QString& table, const QByteArray& package)
{
    if (package.isEmpty())
        return std::nullopt;
    const auto rows = [&controller, &table] {
        QList<quint64> rows;
        const QJsonArray list =
            QJsonDocument::fromJson(mishmesh::toQString(controller.document().rows(mishmesh::utf8(table))).toUtf8())
                .array();
        for (const QJsonValue& item : list)
            rows << quint64(item[QStringLiteral("row")].toInteger());
        return rows;
    };
    const QList<quint64> before = rows();
    if (!controller.run(QStringLiteral("object.receive"),
                        {{"table", table}, {"data", QString::fromLatin1(package.toBase64())}}))
        return std::nullopt;
    for (const quint64 row : rows())
        if (!before.contains(row))
            return row;
    return std::nullopt;
}

// The dragged object in this document: its own, or the copy made from its package (as part of
// the interaction `land` runs in, so dropping is one undo step). `land` gets the row; nothing
// happens if the object can't be had.
inline void land(DocumentController& controller, const Dragged& dragged, const QString& label,
                 const std::function<void(quint64)>& use)
{
    if (dragged.document == controller.documentId()) {
        use(dragged.row);
        return;
    }
    if (dragged.package.isEmpty())
        return;
    controller.beginInteraction(label);
    if (const auto row = receive(controller, dragged.table, dragged.package))
        use(*row);
    controller.endInteraction();
}

// The glTF file (.glb or .gltf) among files dragged in from Finder, if any: dropped anywhere on a
// window, it opens.
inline QString gltfFile(const QMimeData* data)
{
    if (!data || !data->hasUrls())
        return {};
    for (const QUrl& url : data->urls()) {
        const QString suffix = QFileInfo(url.toLocalFile()).suffix().toLower();
        if (url.isLocalFile() && (suffix == u"glb" || suffix == u"gltf"))
            return url.toLocalFile();
    }
    return {};
}

// The HDR image (.hdr or .exr) among files dragged in from Finder, if any: dropped anywhere on a
// window, it becomes the environment, shown behind the scene.
inline QString hdrFile(const QMimeData* data)
{
    if (!data || !data->hasUrls())
        return {};
    for (const QUrl& url : data->urls()) {
        const QString suffix = QFileInfo(url.toLocalFile()).suffix().toLower();
        if (url.isLocalFile() && (suffix == u"hdr" || suffix == u"exr"))
            return url.toLocalFile();
    }
    return {};
}

// Image files dragged in from Finder: the PNG and JPEG ones (the formats core glTF holds).
inline QStringList imageFiles(const QMimeData* data)
{
    QStringList files;
    if (!data || !data->hasUrls())
        return files;
    for (const QUrl& url : data->urls()) {
        const QString suffix = QFileInfo(url.toLocalFile()).suffix().toLower();
        if (url.isLocalFile() && (suffix == u"png" || suffix == u"jpg" || suffix == u"jpeg"))
            files << url.toLocalFile();
    }
    return files;
}

// Makes a texture (and its image, embedded) of each file, as part of the current interaction;
// returns the new textures' rows.
inline QList<quint64> addTextures(DocumentController& controller, const QStringList& files)
{
    const auto rows = [&controller] {
        QList<quint64> rows;
        const QJsonArray list = QJsonDocument::fromJson(
            mishmesh::toQString(controller.document().rows("Texture")).toUtf8()).array();
        for (const QJsonValue& item : list)
            rows << quint64(item[QStringLiteral("row")].toInteger());
        return rows;
    };
    QList<quint64> made;
    for (const QString& path : files) {
        QFile file(path);
        if (!file.open(QIODevice::ReadOnly)) {
            emit controller.error(QObject::tr("Could not read %1:\n%2").arg(path, file.errorString()));
            continue;
        }
        const QList<quint64> before = rows();
        if (!controller.run(QStringLiteral("object.new"),
                            {{"table", "Texture"},
                             {"image", QJsonObject{{"data", QString::fromLatin1(file.readAll().toBase64())},
                                                   {"name", QFileInfo(path).completeBaseName()}}}}))
            continue;
        for (const quint64 row : rows())
            if (!before.contains(row))
                made << row;
    }
    return made;
}

} // namespace objectdrag
