#pragma once

#include <QHash>
#include <QPointer>

#include <QJsonArray>
#include <QJsonObject>
#include <QString>
#include <QWidget>

#include <functional>
#include <map>
#include <vector>

class DocumentController;
class PreviewCache;
class QTimer;
class QVBoxLayout;

// The inspector (ADR-0020): one object's sections as the core's view model describes them (the
// object itself, the components it uses, the rows attached to it), drawn generically: a
// collapsible section per row, a field editor per column. Edits go through `table.set`; shared
// components say how many objects use them and can be made single-user; attached rows can be
// added and removed. Values refresh in place while the sections stay the same.
class InspectorView final : public QWidget
{
    Q_OBJECT

public:
    // Reference menus show `previews` of their rows, where there are any.
    InspectorView(DocumentController& controller, PreviewCache* previews, QWidget* parent = nullptr);

    // Shows `row` of `table`; `withSelf` false leaves out the object's own section (the
    // properties panel draws a node's transform itself).
    // `selfOnly` leaves out the objects it uses and has attached (the document's asset row
    // shows without its default scene).
    void inspect(const QString& table, quint64 row, bool withSelf, bool selfOnly = false);
    void clear();
    // Re-reads the view model after the document changed.
    void refresh();

signals:
    // A reference field was clicked: show that object.
    void inspectRequested(const QString& table, quint64 row);

private:
    // Writes one accessor's values to a file the user picks (ADR-0048).
    void saveAccessor(const QJsonObject& at, const QString& title);
    void rebuild(const QJsonArray& sections);
    QWidget* section(const QJsonObject& section);
    QWidget* editor(const QJsonObject& section, const QJsonObject& field, const QStringList& path,
                    const QString& key, const QJsonValue& value, bool editable, QWidget* parent);
    // Sets the value at `path` within a column (the whole column when `path` is empty).
    void setValue(const QString& table, quint64 row, const QString& column,
                  const QStringList& path, const QJsonValue& value, bool continuous);
    // A reference editor: a menu of `target`'s rows (with None if `nullable`, and New… if
    // `create` is given) showing `current`, and a link to inspect it. `choose` gets the chosen
    // reference, or null; `update` registers how the editor follows new values.
    using Updater = std::function<void(const QJsonValue&)>;
    // `noneText` names the empty choice ("None" if empty).
    QWidget* picker(const QString& target, bool nullable, const QJsonValue& current, bool editable,
                    Updater choose, std::function<void()> create,
                    const std::function<void(Updater)>& update, QWidget* parent,
                    const QString& noneText = {});
    // A mesh's Material Variants section's body: for each variant, the material each primitive
    // shows in it, and the variant shown in the viewports.
    QWidget* variants(const QJsonObject& section, int indent, QWidget* parent);
    // The document's glTF extensions, each with a button that removes it (ADR-0035).
    QWidget* extensions(const QJsonObject& section, int indent, QWidget* parent);
    // A mesh's morph targets: each with its name, default weight, editing its shape, removing it;
    // and adding one (empty, from the mix, from other selected meshes).
    QWidget* morphs(const QJsonObject& section, int indent, QWidget* parent);
    // Makes a new `target` (`object.new`) and assigns it at `path` within `column` of `row`; a
    // texture asks for its image file first.
    void newObject(const QString& target, const QString& table, quint64 row, const QString& column,
                   const QStringList& path);
    void finishInteraction();

    DocumentController& m_controller;
    PreviewCache* m_previews;
    QString m_table;
    quint64 m_row = 0;
    bool m_withSelf = true;
    bool m_selfOnly = false;
    QVBoxLayout* m_layout;
    QWidget* m_content = nullptr;
    QTimer* m_interactionTimer;
    // What the sections are (tables, rows, columns, users), to tell a value change from a
    // structural one.
    QString m_structure;
    // Each column's current value, by "table/row/column", for nested edits.
    std::map<QString, QJsonValue> m_values;
    // Each field's editor by column key, for its animation mark.
    QHash<QString, QPointer<QWidget>> m_marked;
    // Updates each field's editor from a new value of its column.
    std::vector<std::pair<QString, std::function<void(const QJsonValue&)>>> m_updaters;
    // Sections collapsed by the user, by table name, kept across rebuilds.
    std::map<QString, bool> m_collapsed;
};
