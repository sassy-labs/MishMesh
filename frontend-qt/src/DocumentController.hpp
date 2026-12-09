#pragma once

#include "core/MishMesh.hpp"

#include <QJsonObject>
#include <QList>
#include <QObject>
#include <QString>
#include <QTimer>
#include <QUuid>

#include <optional>
#include <type_traits>

// Owns the open document and is the one place the UI changes it. Every mutation goes through
// here, Rust errors become `error` signals (exceptions never reach Qt's event loop), and after
// each mutation `changed` tells the panels what to refresh.
class DocumentController final : public QObject
{
    Q_OBJECT

public:
    enum SelectMode { Replace = 0, Add = 1, Toggle = 2 };

    explicit DocumentController(QObject* parent = nullptr);

    const mishmesh::Document& document() const { return *m_document; }
    QString path() const { return m_path; }
    // Names the open document for drags between windows and apps; a new one for each document.
    QString documentId() const { return m_documentId; }
    bool isModified() const { return m_document->is_modified(); }

    void newDocument();
    bool open(const QString& path);
    bool save(const QString& path);
    // Writes a copy with export options (File → Export…); the document keeps its path and stays
    // unsaved.
    bool exportTo(const QString& path, const mishmesh::ExportSettings& settings);

    // Runs a registered command. Returns false (after emitting `error`) if it failed.
    bool run(const QString& id, const QJsonObject& args = {});
    void select(const QList<quint64>& nodes, SelectMode mode);
    void undo();
    void redo();

    // Refreshes the panels after the document changed elsewhere (Python scripts).
    void refresh() { sync(); }
    // The same, only if anything committed since the last refresh: cheap enough to call often.
    void refreshIfChanged()
    {
        if (m_document->revision() != m_revision)
            sync();
    }

    // A continuous edit (slider or gizmo drag) that undoes as one step.
    void beginInteraction(const QString& label);
    void endInteraction();
    bool isInteracting() const { return m_interacting; }
    // Whether any is open: this controller's, or one the viewport opened itself (a drag or a
    // brush stroke). Panels slow to refresh may wait for it to end.
    bool isDocumentInteracting() const { return m_interacting || m_document->interacting(); }

    // Hands the document to code that edits it directly (the viewport's selection clicks and
    // gizmo drags), then refreshes the panels like any other mutation. `edit` must not throw.
    template <typename Edit> auto edit(Edit&& edit)
    {
        if constexpr (std::is_void_v<decltype(edit(*m_document))>) {
            edit(*m_document);
            sync();
        } else {
            auto result = edit(*m_document);
            sync();
            return result;
        }
    }

    // A long task running in the background, such as a bake (one at a time): `taskChanged`
    // reports its progress, and when it's done its result goes into the document as one undo
    // step. Replacing the document cancels it. Returns false if one is running already.
    bool startTask(rust::Box<mishmesh::Task> task);
    void cancelTask();
    bool hasTask() const { return m_task.has_value(); }
    QString taskLabel() const;
    double taskProgress() const;

signals:
    // The operation Adjust Last Operation would change came or went (ADR-0049).
    void lastOperationChanged();
    // A task started or got further.
    void taskChanged();
    // The task stopped: `applied` if its result is in the document (`message` then says what it
    // did), else cancelled, or failed with `failure` (`message` is what it was doing).
    void taskEnded(const QString& message, bool applied, const QString& failure);
    // `pose`: the animation pose changed (another frame), which only the viewports draw.
    void changed(bool document, bool outliner, bool selection, bool pose);
    // A different document is open now: refresh everything.
    void documentReplaced();
    // An edit deleted objects the file's interactivity graphs may name by index (ADR-0019).
    void interactivityAffected();
    void error(const QString& message);

private:
    void sync();
    void pollTask();
    void dropTask();

    rust::Box<mishmesh::Document> m_document;
    QString m_path;
    QString m_documentId = QUuid::createUuid().toString(QUuid::WithoutBraces);
    // The document's revision at the last sync.
    quint64 m_revision = 0;
    bool m_interacting = false;
    std::optional<rust::Box<mishmesh::Task>> m_task;
    QTimer m_taskTimer;
    // The last operation as JSON, as the core last reported it.
    std::string m_lastOperation;
};
