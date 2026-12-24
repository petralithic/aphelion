// One Settings menu, in the pause menu and on the main menu: the game's own Options screen with
// the game's options and ours together on its pages. Its two pages of options go, since every
// row of theirs is on one of these; its moves, help and delete stay. Appended as an
// AVM1 DoAction after the movie's classes and tables (menu_prepare.rs). The rows come from the
// native side as text (crates/engine/src/option_pages.rs):
//   __aph_n        how many pages
//   __aph_P        name|rows
//   __aph_P_R      kind|label|value|live|help, kind b for a bar (value 0 to 1), c for a choice,
//                  d for something to do; for one of the game's own options |name|number after it,
//                  so that it can keep the game's words in the languages we have none for
//   __aph_gen      grows with every change
//   __aph_click    number:x:y:back, the last click on the 1280 by 720 picture, back 1 for the
//                  right button
// and a press goes back as AphSet P:R:left, right, ok, or =0.5 for a bar.
if (!_root.__aphReady && typeof Options == "function" && typeof OptionList == "function")
{
   _root.__aphReady = true;
   // Rows that show at once; the list turns with the row picked.
   _root.__aphRows = 10;
   _root.__aphRowHeight = 34;
   // What the game calls its Options, and what this menu is called instead.
   _root.__aphNames = new Array(new Array("OPC","AJUSTES"),new Array("OPZ","IMPOSTAZIONI"),new Array("OPTIONE","EINSTELLUNGEN"),new Array("OPTIE","INSTELLINGEN"));
   _root.__aphLocalize = _root.Localize;
   _root.__aphName = function(old)
   {
      var word = old.toUpperCase();
      if (word == "OPTIONS")
      {
         _root.__aphEnglish = _root.__aphLocalize("GEN_TXT_MENU_YESCAPS").toUpperCase() == "YES";
         return _root.__aphEnglish ? "SETTINGS" : "PARAM\u00C8TRES";
      }
      _root.__aphEnglish = false;
      for (var i = 0; i < _root.__aphNames.length; ++i)
      {
         if (word.substr(0,_root.__aphNames[i][0].length) == _root.__aphNames[i][0]) return _root.__aphNames[i][1];
      }
      return old;
   };
   _root.Localize = function(key)
   {
      var text = _root.__aphLocalize(key);
      return key == "GEN_TXT_MENU_OPTCAPS" || key == "GEN_TXT_MENU_FRONTENDOPT" ? _root.__aphName(text) : text;
   };
   // One of the game's own options in the game's words: its label, choice and help.
   _root.__aphOwnWords = function(row)
   {
      if (_root.__aphEnglish) return;
      if (row[2] == "ON") row[2] = _root.onLoc;
      if (row[2] == "OFF") row[2] = _root.offLoc;
      if (row[5] == undefined) return;
      var pages = new Array("gameOptions","controlOptions");
      for (var p = 0; p < 2; ++p)
      {
         var setup = _root[pages[p] + "Setup"];
         for (var i = 0; i < setup.length; ++i)
         {
            if (setup[i][0] != row[5]) continue;
            row[1] = setup[i][2].toUpperCase();
            row[4] = _root[pages[p] + "Descriptions"][i];
            var word = setup[i][3][Number(row[6])];
            if (row[0] == "c" && word != undefined && word != "") row[2] = word.toUpperCase();
            return;
         }
      }
   };
   _root.__aphTell = function(what)
   {
      fscommand("AphSet",what);
   };
   _root.__aphRead = function()
   {
      _root.__aphSeen = _root.__aph_gen;
      var pages = Number(_root.__aph_n);
      if (isNaN(pages)) pages = 0;
      _root.__aphPages = new Array();
      for (var p = 0; p < pages; ++p)
      {
         var id = "aph" + p;
         var head = _root["__aph_" + p].split("|");
         var rows = new Array();
         var setup = new Array();
         var values = new Array();
         var descriptions = new Array();
         var count = Number(head[1]);
         for (var r = 0; r < count; ++r)
         {
            var row = _root["__aph_" + p + "_" + r].split("|");
            _root.__aphOwnWords(row);
            var bar = row[0] == "b";
            var name = id + "_" + r;
            rows.push(row);
            // The game asks about trophies before it changes the row of this name.
            setup.push(new Array(row[5] == "difficulty" ? "difficulty" : name,bar ? "optionBar" : "optionToggle",row[1],new Array(bar ? "" : row[2]),new Array("")));
            values.push(new Array(name,bar ? Number(row[2]) : 0));
            descriptions.push(row[4]);
         }
         _root[id + "Rows"] = rows;
         _root[id + "Setup"] = setup;
         _root[id + "Values"] = values;
         _root[id + "Descriptions"] = descriptions;
         _root.__aphPages.push(new Array(head[0],id,head[2]));
      }
   };
   // Our pages, with the game's delete behind the saves and its moves and help at the end.
   _root.__aphAddPages = function()
   {
      if (_root.__aphPages.length == 0) return;
      var last = new Array();
      var remove = undefined;
      for (var i = 0; i < _root.optionCategories.length; ++i)
      {
         var id = _root.optionCategories[i][1];
         if (id == "delete") remove = new Array(_root.__aphEnglish ? "DELETE SAVES" : _root.optionCategories[i][0],id);
         else if (id != "gameOptions" && id != "controlOptions" && id.substr(0,3) != "aph") last.push(_root.optionCategories[i]);
      }
      var all = new Array();
      for (var p = 0; p < _root.__aphPages.length; ++p)
      {
         all.push(_root.__aphPages[p]);
         if (remove && _root.__aphPages[p][2] == "saves")
         {
            all.push(remove);
            remove = undefined;
         }
      }
      if (remove) all.push(remove);
      for (var i = 0; i < last.length; ++i) all.push(last[i]);
      _root.optionCategories = all;
   };
   _root.__aphPlace = function(list)
   {
      var shown = Math.min(_root.__aphRows,list.options.length);
      var top = list._I - Math.floor(shown / 2);
      if (top > list.options.length - shown) top = list.options.length - shown;
      if (top < 0) top = 0;
      list.__aphTop = top;
      for (var i = 0; i < list.options.length; ++i)
      {
         var option = list.options[i];
         option._y = (i - top) * _root.__aphRowHeight;
         option._visible = i >= top && i < top + shown;
         // The last row at an edge with more behind it is faint, and one that can't change now.
         var more = i == top && top > 0 || i == top + shown - 1 && i < list.options.length - 1;
         option._alpha = more || option.__aphRow[3] == "0" ? 45 : 100;
      }
      return shown;
   };
   _root.__aphDress = function(option,page,index,row)
   {
      option.__aphRow = row;
      option.__aphAt = page + ":" + index;
      option.ChangeValue = function(direction)
      {
         fscommand("playSound","UI_OptionSlider_Move");
         _root.__aphTell(this.__aphAt + ":" + (this.__aphRow[5] != "difficulty" && PadValues.IsEnterPressed() ? "ok" : direction < 0 ? "left" : "right"));
      };
      if (row[0] == "d")
      {
         option.SetArrows = function()
         {
            this.leftArrow._alpha = 0;
            this.rightArrow._alpha = 0;
         };
         option.SetArrows();
      }
   };
   _root.__aphPageOf = function(options)
   {
      var id = _root.optionCategories[options._I][1];
      return id.substr(0,3) == "aph" ? Number(id.substr(3)) : -1;
   };
   Options.prototype.__aphInit = Options.prototype.Init;
   Options.prototype.Init = function()
   {
      _root.__aphOptions = this;
      _root.__aphRead();
      _root.__aphAddPages();
      this.__aphInit();
      // What a row does, under the rows: with this many pages the game's place for it is over them.
      this.descriptionText._width = 620;
      this.descriptionText._x = this.dividerLine._x + 25;
   };
   Options.prototype.__aphSetOptionMenu = Options.prototype.SetOptionMenu;
   Options.prototype.SetOptionMenu = function(direction)
   {
      this.__aphSetOptionMenu(direction);
      var page = _root.__aphPageOf(this);
      if (page < 0) return;
      var list = this.currentMenu;
      list.__aphPage = page;
      for (var i = 0; i < list.options.length; ++i)
      {
         _root.__aphDress(list.options[i],page,i,_root["aph" + page + "Rows"][i]);
      }
      var shown = _root.__aphPlace(list);
      list._y = 360 - shown * _root.__aphRowHeight / 2 - this.menuYOffset;
   };
   OptionList.prototype.__aphUpdateList = OptionList.prototype.UpdateList;
   OptionList.prototype.UpdateList = function()
   {
      this.__aphUpdateList();
      if (this.__aphPage != undefined) _root.__aphPlace(this);
   };
   // The rows read again: in place, or built again when there are others now.
   _root.__aphRefresh = function(options)
   {
      var list = options.currentMenu;
      _root.__aphRead();
      if (list.__aphPage == undefined) return;
      var rows = _root["aph" + list.__aphPage + "Rows"];
      var same = rows.length == list.options.length;
      for (var i = 0; same && i < rows.length; ++i)
      {
         same = (rows[i][0] == "b") == (list.options[i].__aphRow[0] == "b") && (rows[i][0] == "d") == (list.options[i].__aphRow[0] == "d");
      }
      list.optionsSetup = _root["aph" + list.__aphPage + "Setup"];
      if (!same)
      {
         for (var i = 0; i < list.options.length; ++i) list.options[i].removeMovieClip();
         if (list._I >= rows.length) list._I = rows.length - 1;
         list._lastI = list._I;
         list.CreateOptions();
         if (!list.focus) list.options[list._I].ToggleFocus();
         for (var i = 0; i < rows.length; ++i) _root.__aphDress(list.options[i],list.__aphPage,i,rows[i]);
      }
      else
      {
         for (var i = 0; i < rows.length; ++i)
         {
            var option = list.options[i];
            var old = option.__aphRow;
            option.__aphRow = rows[i];
            if (old[1] == rows[i][1] && old[2] == rows[i][2]) continue;
            if (rows[i][0] == "b") option._I = Number(rows[i][2]);
            else option.valuesArray = new Array(rows[i][2]);
            option.titleText = rows[i][1];
            option.SetTitle();
            option.ResetValue();
         }
      }
      _root.__aphPlace(list);
      if (!options.categoryFocus) list.SetDescription();
   };
   _root.__aphClick = function(options,x,y)
   {
      var at = new Object();
      at.x = x;
      at.y = y;
      options.globalToLocal(at);
      var categories = options.categoriesList;
      var list = options.currentMenu;
      // The pages are left of the rows' names.
      if (at.x < (list.options.length > 0 ? list._x - 15 : options.dividerLine._x))
      {
         if (!options.categoryFocus)
         {
            options.ToggleCategoryFocus();
            fscommand("playSound","UI_ClosingMenu");
         }
         var row = Math.floor((at.y - categories._y) / 35);
         if (row < 0 || row >= _root.optionCategories.length || row == options._I) return;
         fscommand("playSound","UI_CursorMove");
         options.SetOptionMenu(row - options._I);
         return;
      }
      if (list.options == undefined) return;
      var top = list.__aphTop == undefined ? 0 : list.__aphTop;
      var row = top + Math.floor((at.y - list._y) / _root.__aphRowHeight);
      if (at.y < list._y || row >= list.options.length || !list.options[row]._visible) return;
      if (options.categoryFocus) options.ToggleCategoryFocus();
      if (row != list._I)
      {
         fscommand("playSound","UI_CursorMove");
         list.ChangeSelection(row - list._I);
      }
      var option = list.options[row];
      if (option.valueBar)
      {
         var on = new Object();
         on.x = x;
         on.y = y;
         option.valueBar.globalToLocal(on);
         var part = (on.x - option.valueBar.bar._x) / option.valueBar.bar._widthInit;
         if (part < -0.05 || part > 1.05) return;
         part = Math.max(0,Math.min(1,part));
         if (option.__aphAt != undefined)
         {
            _root.__aphTell(option.__aphAt + ":=" + part);
            return;
         }
         option._I = part;
         option.ResetValue();
         list.SaveChanges();
         return;
      }
      var left = list._x + option.optionValue._x - 30;
      if (at.x < left && option.__aphRow[0] != "d") return;
      if (option.__aphRow[0] == "d" || option.__aphRow[0] == "k") _root.__aphTell(option.__aphAt + ":ok");
      else list.ChangeValue(at.x < left + 30 + option.optionValue._width / 2 ? -1 : 1);
   };
   // The list the game's own menu shows, with nothing over it.
   _root.__aphList = function()
   {
      var menu = _root.mainMenu;
      if (!menu.popupList || _root.transition || _root.saveOpen || _root.loadOpen) return undefined;
      return menu.menuOpen || _root.optionsOpen ? menu.popupList : undefined;
   };
   _root.__aphClickList = function(list,x,y)
   {
      var menu = _root.mainMenu;
      var at = new Object();
      at.x = x;
      at.y = y;
      menu.globalToLocal(at);
      var count = list.listArray.length;
      var row = Math.floor((at.y - list._y) / list.defListDelta);
      if (row < 0 || row >= count || at.x < list._x - 60 || at.x > list._x + list._width + 60) return;
      var step = row - list._I;
      if (step != 0)
      {
         fscommand("playSound","UI_CursorMove");
         list.ChangeSelection(step);
         if (menu.popupList2) menu.popupList2.ChangeSelection(step);
      }
      if (menu.menuOpen)
      {
         // As its own input handler does for the confirm button.
         Timing.StopTiming("_root.mainMenu.MaxPauseMenu");
         menu.SwitchMenu();
         menu.MinPauseMenu();
      }
      else
      {
         fscommand("playSound","UI_OpeningMenu");
         _root.OptionSelected(list._I);
      }
   };
   _root.__aphBack = function(options)
   {
      var menu = _root.mainMenu;
      if (options && (!options.categoryFocus || options.frontEnd))
      {
         fscommand("playSound","UI_ClosingMenu");
         if (options.categoryFocus) _root.RemoveGameOptions();
         else options.ToggleCategoryFocus();
         return;
      }
      if (menu.menuOpen)
      {
         menu.Close();
         return;
      }
      // A screen of the pause menu's, as its own handler leaves it.
      var screen = _root[menu.pauseMenuArray[menu.currentMenu][1]];
      if (screen.focus)
      {
         menu.MaxPauseMenu();
         screen.ToggleFocus();
      }
   };
   // The game's question box: a click on an answer, or back for no. As its own input handler ends it.
   _root.__aphAnswer = function(box,x,y,back)
   {
      var at = new Object();
      at.x = x;
      at.y = y;
      box.globalToLocal(at);
      var pick = back ? 1 : -1;
      for (var i = 0; pick < 0 && i < 2; ++i)
      {
         var word = box["option" + i];
         if (at.x > word._x - 50 && at.x < word._x + word._width + 50 && at.y > word._y - 12 && at.y < word._y + word._height + 12) pick = i;
      }
      if (pick < 0) return;
      fscommand("playSound",pick == 0 ? "UI_ActivateSelect" : "UI_InvalidInput");
      box.previousMenu.ConfirmSelection(pick == 0);
      box.previousMenu.ToggleFocus();
      box.previousMenu.SetButtonHints();
      box.removeMovieClip();
   };
   // Far above the depths the movie puts its own clips at: one there would take this one's place.
   _root.createEmptyMovieClip("__aphDriver",900001);
   _root.__aphDriver.onEnterFrame = function()
   {
      var options = _root.__aphOptions;
      if (!options._parent || !options.categoriesList) options = undefined;
      if (options && _root.__aph_gen != _root.__aphSeen) _root.__aphRefresh(options);
      // The main menu's list stays behind its Options.
      var list = options.frontEnd ? undefined : _root.__aphList();
      if (list) options = undefined;
      else if (options && options.categoryFocus && !options.focus) options = undefined;
      var box = _root.ConfirmationMenu;
      if (!box.focus || box.transition || !box.previousMenu) box = undefined;
      if (!box && !list && !options && !_root.mainMenu.pauseMenuArray) return;
      fscommand("AphSet","up");
      if (_root.__aph_click == _root.__aphClicked) return;
      var first = _root.__aphClicked == undefined;
      _root.__aphClicked = _root.__aph_click;
      if (first || !box && options.transition) return;
      var click = _root.__aph_click.split(":");
      var x = Number(click[1]);
      var y = Number(click[2]);
      if (box) _root.__aphAnswer(box,x,y,click[3] == "1");
      else if (click[3] == "1" || y > 610 && (options.frontEnd ? x > 1030 : x < 340)) _root.__aphBack(options);
      else if (options) _root.__aphClick(options,x,y);
      else if (list) _root.__aphClickList(list,x,y);
   };
}
